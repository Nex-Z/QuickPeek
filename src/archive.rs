use crate::core::{Kind, detect};
use flate2::read::GzDecoder;
use serde::Serialize;
use std::{
    collections::HashMap,
    fs::File,
    io::{self, Read},
    os::windows::process::CommandExt,
    path::{Path, PathBuf},
    process::{Command, Stdio},
};

#[derive(Debug, Serialize)]
pub struct Entry {
    pub path: String,
    pub size: Option<u64>,
    size_label: Option<String>,
    pub directory: bool,
    pub kind: Kind,
}

const MAX_ENTRIES: usize = 10_000;
const MAX_NAME_BYTES: usize = 8 * 1024 * 1024;
const MEMBER_LIMIT: u64 = 64 * 1024 * 1024;
const MAX_TAR_STREAM_BYTES: u64 = 512 * 1024 * 1024;

fn zip(path: &Path) -> Result<zip::ZipArchive<File>, String> {
    zip::ZipArchive::new(File::open(path).map_err(|e| e.to_string())?).map_err(|e| e.to_string())
}

fn is_zip(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("zip"))
}

fn is_tar_plain(path: &Path) -> bool {
    path.extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("tar"))
}

fn is_tar_gz(path: &Path) -> bool {
    if path
        .extension()
        .is_some_and(|e| e.eq_ignore_ascii_case("tgz"))
    {
        return true;
    }
    path.file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|name| {
            let lower = name.to_ascii_lowercase();
            lower.len() > 7 && lower.ends_with(".tar.gz")
        })
}

struct BoundedRead<R> {
    inner: R,
    remaining: u64,
    exceeded: bool,
}

impl<R: Read> BoundedRead<R> {
    fn new(inner: R, limit: u64) -> Self {
        Self {
            inner,
            remaining: limit,
            exceeded: false,
        }
    }
}

impl<R: Read> Read for BoundedRead<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.remaining == 0 {
            let mut probe = [0u8; 1];
            if self.inner.read(&mut probe)? > 0 {
                self.exceeded = true;
                return Err(io::Error::new(
                    io::ErrorKind::FileTooLarge,
                    "归档解压数据超过预览上限",
                ));
            }
            return Ok(0);
        }
        let max_len = (buf.len() as u64).min(self.remaining) as usize;
        let n = self.inner.read(&mut buf[..max_len])?;
        self.remaining -= n as u64;
        Ok(n)
    }
}

fn decode_acp(raw: &[u8]) -> String {
    if raw.is_empty() {
        return String::new();
    }
    use windows::Win32::Globalization::{CP_ACP, MultiByteToWideChar};
    let mut wide = vec![0; raw.len()];
    let n = unsafe { MultiByteToWideChar(CP_ACP, Default::default(), raw, Some(&mut wide)) };
    String::from_utf16_lossy(&wide[..n.max(0) as usize])
}

fn decode_tar_bytes(raw: &[u8]) -> String {
    let trimmed = raw.strip_suffix(b"\0").unwrap_or(raw);
    if let Ok(utf8) = std::str::from_utf8(trimmed) {
        return utf8.to_owned();
    }
    decode_acp(trimmed)
}

fn normalize_tar_path(raw: &str) -> Option<(String, bool)> {
    let mut parts = Vec::new();
    let mut unsafe_path = raw.starts_with('/') || raw.starts_with('\\');
    for seg in raw.split(['/', '\\']) {
        if seg.is_empty() || seg == "." {
            continue;
        }
        if seg == ".." || seg.contains(':') {
            unsafe_path = true;
        }
        parts.push(seg);
    }
    if parts.is_empty() {
        return None;
    }
    Some((parts.join("/"), unsafe_path))
}

fn read_tar_entries<R: Read>(
    reader: R,
    cancelled: &impl Fn() -> bool,
) -> Result<(Vec<Entry>, bool), String> {
    let mut archive = tar::Archive::new(BoundedRead::new(reader, MAX_TAR_STREAM_BYTES));
    let mut entries = Vec::new();
    let mut name_bytes = 0usize;
    let mut truncated = false;
    let mut file_counts: HashMap<String, usize> = HashMap::new();

    let iter = archive
        .entries()
        .map_err(|_| "无法读取 TAR 归档，文件可能已损坏".to_string())?;

    for item in iter {
        if cancelled() {
            return Err("预览已取消".into());
        }
        let item = match item {
            Ok(entry) => entry,
            Err(err) if err.kind() == io::ErrorKind::FileTooLarge => {
                truncated = true;
                break;
            }
            Err(_) => {
                return Err("无法读取 TAR 归档条目，文件可能已损坏或截断".into());
            }
        };
        let entry_type = item.header().entry_type();
        let raw_name = decode_tar_bytes(item.path_bytes().as_ref());
        let Some((norm_path, unsafe_path)) = normalize_tar_path(&raw_name) else {
            continue;
        };
        if entries.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        name_bytes += norm_path.len();
        if name_bytes > MAX_NAME_BYTES {
            truncated = true;
            break;
        }

        let directory = entry_type.is_dir();
        let regular_file = entry_type.is_file();
        let size = if regular_file {
            Some(item.size())
        } else {
            None
        };
        let kind = if !directory && regular_file && !unsafe_path {
            detect(Path::new(&norm_path))
        } else {
            Kind::Unknown
        };
        if !directory {
            *file_counts.entry(norm_path.clone()).or_insert(0) += 1;
        }
        entries.push(Entry {
            path: norm_path,
            size,
            size_label: size.map(crate::core::size),
            directory,
            kind,
        });
    }

    // Any duplicate normalized file path (e.g. `a.txt` and `./a.txt`, or a hard link
    // sharing the same normalized path) stays distinctly visible in the listing as
    // listing-only so opening never returns ambiguous or fabricated content.
    for entry in &mut entries {
        if !entry.directory && file_counts.get(&entry.path).copied().unwrap_or(0) > 1 {
            entry.kind = Kind::Unknown;
        }
    }

    Ok((entries, truncated))
}

fn extract_tar_member<R: Read>(
    reader: R,
    requested_norm: &str,
    target: &Path,
) -> Result<(), String> {
    let mut archive = tar::Archive::new(BoundedRead::new(reader, MAX_TAR_STREAM_BYTES));
    let iter = archive
        .entries()
        .map_err(|_| "无法读取 TAR 归档，文件可能已损坏".to_string())?;

    let mut matched = false;
    for item in iter {
        let item = item.map_err(|e| {
            if e.kind() == io::ErrorKind::FileTooLarge {
                "归档解压数据超过预览上限".to_string()
            } else {
                "无法读取 TAR 归档条目，文件可能已损坏或截断".to_string()
            }
        })?;
        let entry_type = item.header().entry_type();
        if entry_type.is_dir() {
            continue;
        }
        let raw_name = decode_tar_bytes(item.path_bytes().as_ref());
        let Some((norm_path, unsafe_path)) = normalize_tar_path(&raw_name) else {
            continue;
        };
        if norm_path != requested_norm {
            continue;
        }
        if unsafe_path {
            return Err("无效的归档成员路径".into());
        }
        if matched {
            let _ = std::fs::remove_file(target);
            return Err("归档中存在同名文件，无法唯一确定要预览的条目".into());
        }
        if !entry_type.is_file() {
            return Err("此归档条目为链接或特殊文件，仅支持列表查看".into());
        }
        if item.size() > MEMBER_LIMIT {
            return Err("仅支持预览 64 MB 以内的文件".into());
        }
        let mut out = File::create(target).map_err(|e| e.to_string())?;
        let copied = io::copy(&mut item.take(MEMBER_LIMIT + 1), &mut out)
            .map_err(|e| e.to_string())?;
        if copied > MEMBER_LIMIT {
            let _ = std::fs::remove_file(target);
            return Err("文件超过 64 MB".into());
        }
        matched = true;
    }

    if !matched {
        return Err("归档中未找到指定条目".into());
    }
    Ok(())
}

pub fn entries(path: &Path, cancelled: &impl Fn() -> bool) -> Result<(Vec<Entry>, bool), String> {
    if is_zip(path) {
        let mut archive = zip(path)?;
        let count = archive.len();
        let mut entries = Vec::new();
        let mut bytes = 0;
        for i in 0..count.min(MAX_ENTRIES) {
            if cancelled() {
                return Err("预览已取消".into());
            }
            let item = archive.by_index_raw(i).map_err(|e| e.to_string())?;
            bytes += item.name().len();
            if bytes > MAX_NAME_BYTES {
                return Ok((entries, true));
            }
            entries.push(Entry {
                kind: detect(Path::new(item.name())),
                path: item.name().to_owned(),
                directory: item.is_dir(),
                size: Some(item.size()),
                size_label: Some(crate::core::size(item.size())),
            });
        }
        return Ok((entries, count > MAX_ENTRIES));
    }
    if is_tar_plain(path) {
        let file = File::open(path).map_err(|e| e.to_string())?;
        return read_tar_entries(file, cancelled);
    }
    if is_tar_gz(path) {
        let file = File::open(path).map_err(|e| e.to_string())?;
        return read_tar_entries(GzDecoder::new(file), cancelled);
    }
    // 7z and RAR use Windows bsdtar mtree output; no members are written to disk.
    let mut command = tar()?;
    let source = path.canonicalize().map_err(|e| e.to_string())?;
    let mut archive_arg = std::ffi::OsString::from("@");
    archive_arg.push(source);
    command
        .args(["-cf", "-", "--format=mtree", "--options", "!all,type,size"])
        .arg(archive_arg);
    let (bytes, mut truncated) = output(command, MAX_NAME_BYTES as u64)?;
    let mut entries = Vec::new();
    for line in bytes.split_inclusive(|&c| c == b'\n') {
        if cancelled() {
            return Err("预览已取消".into());
        }
        if !line.starts_with(b"./") || (truncated && !line.ends_with(b"\n")) {
            continue;
        }
        if entries.len() == MAX_ENTRIES {
            truncated = true;
            break;
        }
        let mut fields = line
            .split(|c| c.is_ascii_whitespace())
            .filter(|s| !s.is_empty());
        let name = fields.next().unwrap();
        let path = decode_name(&name[2..]).trim_start_matches("./").to_owned();
        if path.is_empty() {
            continue;
        }
        let mut entry = Entry {
            kind: detect(Path::new(&path)),
            path,
            directory: false,
            size: None,
            size_label: None,
        };
        let mut regular_file = false;
        for f in fields {
            if f == b"type=dir" {
                entry.directory = true
            } else if f == b"type=file" {
                regular_file = true
            }
            if let Some(size) = f.strip_prefix(b"size=") {
                entry.size = std::str::from_utf8(size).ok().and_then(|s| s.parse().ok())
            }
        }
        if !entry.directory && !regular_file {
            entry.kind = Kind::Unknown;
        }
        entry.size_label = entry.size.map(crate::core::size);
        entries.push(entry);
    }
    Ok((entries, truncated))
}

fn decode_name(name: &[u8]) -> String {
    let mut raw = Vec::new();
    let mut i = 0;
    while i < name.len() {
        if name[i] == b'\\'
            && let Some(digits) = name.get(i + 1..i + 4)
            && digits.iter().all(|d| (b'0'..=b'7').contains(d))
        {
            raw.push(((digits[0] - 48) << 6) | ((digits[1] - 48) << 3) | (digits[2] - 48));
            i += 4;
        } else {
            raw.push(name[i]);
            i += 1;
        }
    }
    decode_acp(&raw)
}

fn tar() -> Result<Command, String> {
    let root = std::env::var_os("SystemRoot").ok_or("找不到 Windows 系统目录")?;
    let mut cmd = Command::new(Path::new(&root).join("System32/tar.exe"));
    cmd.creation_flags(0x08000000)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    Ok(cmd)
}

fn output(mut cmd: Command, limit: u64) -> Result<(Vec<u8>, bool), String> {
    let mut child = cmd.spawn().map_err(|e| e.to_string())?;
    let mut data = Vec::new();
    let read = child
        .stdout
        .take()
        .unwrap()
        .take(limit + 1)
        .read_to_end(&mut data);
    let truncated = data.len() as u64 > limit;
    if truncated || read.is_err() {
        let _ = child.kill();
    }
    let status = child.wait().map_err(|e| e.to_string())?;
    read.map_err(|e| e.to_string())?;
    if !status.success() && !truncated {
        return Err("无法读取压缩包条目，文件可能已加密、损坏或系统 tar 不支持该格式".into());
    }
    Ok((data, truncated))
}

pub fn member(path: &Path, name: &str) -> Result<(tempfile::TempDir, PathBuf), String> {
    if name.split(['/', '\\']).any(|part| part == "..") {
        return Err("无效的归档成员路径".into());
    }
    let leaf = name.rsplit(['/', '\\']).next().unwrap_or("");
    if leaf.is_empty() || leaf.contains(':') || detect(Path::new(leaf)) == Kind::Unknown {
        return Err("此文件类型暂未提供内容预览".into());
    }
    let dir = tempfile::tempdir().map_err(|e| e.to_string())?;
    // Keep the member recognizable without using its directories or a DOS device name.
    let leaf = Path::new(leaf);
    let stem: String = leaf
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .chars()
        .take(70)
        .map(|c| {
            if c.is_control() || "<>|?*\"".contains(c) {
                '_'
            } else {
                c
            }
        })
        .collect();
    let ext = leaf.extension().ok_or("文件没有扩展名")?.to_string_lossy();
    let target = dir.path().join(format!("包内 - {stem}.{ext}"));
    if is_zip(path) {
        let mut archive = zip(path)?;
        let entry = archive.by_name(name).map_err(|e| e.to_string())?;
        if entry.is_dir() || entry.size() > MEMBER_LIMIT {
            return Err("仅支持预览 64 MB 以内的文件".into());
        }
        let mut out = File::create(&target).map_err(|e| e.to_string())?;
        let size = io::copy(&mut entry.take(MEMBER_LIMIT + 1), &mut out)
            .map_err(|e| e.to_string())?;
        if size > MEMBER_LIMIT {
            return Err("文件超过 64 MB".into());
        }
    } else if is_tar_plain(path) {
        let (norm, unsafe_path) =
            normalize_tar_path(name).ok_or_else(|| "无效的归档成员路径".to_string())?;
        if unsafe_path {
            return Err("无效的归档成员路径".into());
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        extract_tar_member(file, &norm, &target)?;
    } else if is_tar_gz(path) {
        let (norm, unsafe_path) =
            normalize_tar_path(name).ok_or_else(|| "无效的归档成员路径".to_string())?;
        if unsafe_path {
            return Err("无效的归档成员路径".into());
        }
        let file = File::open(path).map_err(|e| e.to_string())?;
        extract_tar_member(GzDecoder::new(file), &norm, &target)?;
    } else {
        // bsdtar accepts shell patterns even with --; escape metacharacters.
        let pattern = name
            .chars()
            .map(|c| match c {
                '*' => "[*]".into(),
                '?' => "[?]".into(),
                '[' => "[[]".into(),
                c => c.to_string(),
            })
            .collect::<String>();
        let mut cmd = tar()?;
        cmd.args(["-xOf"])
            .arg(path)
            .args(["--no-recursion", "--"])
            .arg(pattern);
        let (bytes, truncated) = output(cmd, MEMBER_LIMIT)?;
        if truncated {
            return Err("文件超过 64 MB".into());
        }
        std::fs::write(&target, bytes).map_err(|e| e.to_string())?;
    }
    Ok((dir, target))
}
