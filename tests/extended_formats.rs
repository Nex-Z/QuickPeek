use quickpeek::core;
use std::path::Path;

fn pages(extension: &str) -> Vec<String> {
    let path = Path::new("tests/fixtures/formats").join(format!("sample.{extension}"));
    let before = std::fs::read(&path).unwrap();
    let doc = core::load(&path).unwrap_or_else(|error| panic!("{extension}: {error}"));
    let preview = doc.preview.unwrap();
    let js = std::fs::read_to_string(preview.0.with_extension("data.js")).unwrap();
    let payload: serde_json::Value = serde_json::from_str(
        js.strip_prefix("const data = ")
            .unwrap()
            .trim_end()
            .trim_end_matches(';'),
    )
    .unwrap();
    assert_eq!(std::fs::read(path).unwrap(), before);
    serde_json::from_value(payload["rendered_pages"].clone()).unwrap()
}

#[test]
fn office_content_and_presentation_order() {
    let word = &pages("docx")[0];
    for part in ["项目摘要", "font-weight:bold", "<table>", "Table cell"] {
        assert!(word.contains(part), "{part}");
    }
    let slides = pages("pptx");
    assert_eq!(slides.len(), 2);
    assert!(slides[0].contains("First slide"));
    assert!(slides[1].contains("Second slide"));
}

#[test]
fn epub_uses_spine_order() {
    let chapters = pages("epub");
    assert_eq!(chapters.len(), 2);
    assert!(chapters[0].contains("<h1>Chapter b</h1>"));
    assert!(chapters[1].contains("<h1>Chapter a</h1>"));
}

#[test]
fn archive_listings_include_members_and_sizes() {
    for kind in ["zip", "7z", "rar"] {
        let path = Path::new("tests/fixtures/formats").join(format!("sample.{kind}"));
        let (entries, truncated) = quickpeek::archive::entries(&path, &|| false).unwrap();
        assert!(!truncated);
        let member = entries
            .iter()
            .find(|e| e.path == "folder/sub/note.txt")
            .expect(kind);
        assert_eq!(member.size, Some(9));
        let (dir, file) = quickpeek::archive::member(&path, &member.path).unwrap();
        assert_eq!(std::fs::read(&file).unwrap(), b"QuickPeek");
        drop(dir);
        assert!(!file.exists());
    }
}

#[test]
fn svg_email_and_rtf() {
    assert!(pages("svg")[0].contains("data:image/svg+xml;base64,"));
    let mail = &pages("eml")[0];
    for part in ["邮件样例", "邮件正文", "附件.txt", "alice@example.com"] {
        assert!(mail.contains(part), "{part}");
    }
    let rtf = &pages("rtf")[0];
    assert!(
        rtf.contains("<strong>") && rtf.contains("Bold") && rtf.contains("<em>"),
        "{rtf}"
    );
}

#[test]
fn svg_accepts_utf16_and_a_doctype() {
    let path = std::env::temp_dir().join(format!("quickpeek-svg-{}.svg", std::process::id()));
    let source = r#"<?xml version="1.0" encoding="UTF-16"?><!DOCTYPE svg><svg xmlns="http://www.w3.org/2000/svg" width="10" height="10"/>"#;
    let mut bytes = vec![0xff, 0xfe];
    bytes.extend(source.encode_utf16().flat_map(u16::to_le_bytes));
    std::fs::write(&path, bytes).unwrap();
    let result = core::load(&path);
    std::fs::remove_file(path).unwrap();
    assert!(result.unwrap().preview.is_some());
}

#[test]
fn tar_targz_and_tgz_detection_listing_and_extraction() {
    use quickpeek::core::Kind;
    assert_eq!(core::detect(Path::new("release.tar")), Kind::Archive);
    assert_eq!(core::detect(Path::new("release.TAR")), Kind::Archive);
    assert_eq!(core::detect(Path::new("release.tar.gz")), Kind::Archive);
    assert_eq!(core::detect(Path::new("release.TAR.GZ")), Kind::Archive);
    assert_eq!(core::detect(Path::new("release.tgz")), Kind::Archive);
    assert_eq!(core::detect(Path::new("release.TGZ")), Kind::Archive);
    assert_eq!(core::detect(Path::new("notes.log.gz")), Kind::Unknown);
    assert_eq!(core::detect(Path::new(".tar.gz")), Kind::Unknown);

    let root = tempfile::tempdir().unwrap();
    let src = root.path().join("src");
    std::fs::create_dir_all(src.join("folder/sub")).unwrap();
    std::fs::write(src.join("folder/sub/note.txt"), b"QuickPeek").unwrap();
    std::fs::write(src.join("folder/中文说明.txt"), "你好").unwrap();

    // Windows tar can fail to encode Chinese filenames under a Western code page.
    let mut builder = tar::Builder::new(Vec::new());
    builder.append_dir_all("folder", src.join("folder")).unwrap();
    let plain = builder.into_inner().unwrap();
    let mut gzip = flate2::read::GzEncoder::new(plain.as_slice(), flate2::Compression::default());
    let mut compressed = Vec::new();
    std::io::Read::read_to_end(&mut gzip, &mut compressed).unwrap();

    for (name, bytes) in [
        ("sample.tar", &plain),
        ("sample.tar.gz", &compressed),
        ("sample.tgz", &compressed),
    ] {
        let archive_path = root.path().join(name);
        std::fs::write(&archive_path, bytes).unwrap();
        let (entries, truncated) = quickpeek::archive::entries(&archive_path, &|| false).unwrap();
        assert!(!truncated, "{name}");
        let note = entries
            .iter()
            .find(|e| e.path == "folder/sub/note.txt")
            .expect(name);
        assert_eq!(note.size, Some(9));
        assert!(!note.directory);
        assert!(
            entries.iter().any(|e| e.path == "folder/中文说明.txt"),
            "{name} should list Chinese entry"
        );

        let (dir, extracted) = quickpeek::archive::member(&archive_path, &note.path).unwrap();
        assert_eq!(std::fs::read(&extracted).unwrap(), b"QuickPeek");
        drop(dir);
        assert!(!extracted.exists());

        assert!(quickpeek::archive::member(&archive_path, "../escape.txt").is_err());

        let doc = core::load(&archive_path).unwrap();
        assert_eq!(doc.kind, Kind::Archive);
        assert!(doc.preview.is_some());
    }

    let corrupt = root.path().join("corrupt.tar.gz");
    std::fs::write(&corrupt, b"not a valid tar.gz archive").unwrap();
    assert!(quickpeek::archive::entries(&corrupt, &|| false).is_err());
}

#[test]
fn tar_handles_duplicate_normalized_names_hard_links_and_utf8_names_on_acp936() {
    use quickpeek::core::Kind;
    let root = tempfile::tempdir().unwrap();
    let tar_path = root.path().join("edge-cases.tar");

    {
        let file = std::fs::File::create(&tar_path).unwrap();
        let mut builder = tar::Builder::new(file);

        // 1. Valid duplicate normalized file names: `./dup/note.txt` and `dup/note.txt`
        let mut h1 = tar::Header::new_gnu();
        h1.set_entry_type(tar::EntryType::Regular);
        h1.set_size(5);
        h1.set_mode(0o644);
        builder
            .append_data(&mut h1, "./dup/note.txt", &b"first"[..])
            .unwrap();

        let mut h2 = tar::Header::new_gnu();
        h2.set_entry_type(tar::EntryType::Regular);
        h2.set_size(6);
        h2.set_mode(0o644);
        builder
            .append_data(&mut h2, "dup/note.txt", &b"second"[..])
            .unwrap();

        // 2. Hard link entry (size 0 in header, must be listing-only, never fabricated 0-byte content)
        let mut hl = tar::Header::new_gnu();
        hl.set_entry_type(tar::EntryType::Link);
        hl.set_size(0);
        hl.set_mode(0o644);
        builder
            .append_link(&mut hl, "links/hard.txt", "dup/note.txt")
            .unwrap();

        // 3. UTF-8 GNU/USTAR name with characters outside Windows ACP 936 (GBK): emoji, Korean, accented Latin
        let utf8_name = "utf8/café-한글-🚀.txt";
        let mut hu = tar::Header::new_gnu();
        hu.set_entry_type(tar::EntryType::Regular);
        hu.set_size(7);
        hu.set_mode(0o644);
        builder
            .append_data(&mut hu, utf8_name, &b"utf8-ok"[..])
            .unwrap();

        builder.finish().unwrap();
    }

    let (entries, truncated) = quickpeek::archive::entries(&tar_path, &|| false).unwrap();
    assert!(!truncated);

    // Distinct duplicate entries remain visible with their own sizes, but are listing-only.
    let dups: Vec<_> = entries.iter().filter(|e| e.path == "dup/note.txt").collect();
    assert_eq!(dups.len(), 2, "both duplicate normalized entries must be listed");
    assert_eq!(dups[0].size, Some(5));
    assert_eq!(dups[1].size, Some(6));
    assert_eq!(dups[0].kind, Kind::Unknown);
    assert_eq!(dups[1].kind, Kind::Unknown);
    assert!(
        quickpeek::archive::member(&tar_path, "dup/note.txt").is_err(),
        "ambiguous duplicate TAR extraction must fail"
    );

    // Hard link is listing-only with no fabricated 0-byte size or extraction.
    let hard = entries
        .iter()
        .find(|e| e.path == "links/hard.txt")
        .expect("hard link listed");
    assert_eq!(hard.kind, Kind::Unknown);
    assert_eq!(hard.size, None);
    assert!(quickpeek::archive::member(&tar_path, "links/hard.txt").is_err());

    // UTF-8 GNU/USTAR name decodes cleanly on ACP 936 and extracts accurately.
    let utf8_entry = entries
        .iter()
        .find(|e| e.path == "utf8/café-한글-🚀.txt")
        .expect("UTF-8 GNU name must not be corrupted by ACP 936");
    assert_eq!(utf8_entry.kind, Kind::Text);
    assert_eq!(utf8_entry.size, Some(7));
    let (dir, extracted) = quickpeek::archive::member(&tar_path, &utf8_entry.path).unwrap();
    assert_eq!(std::fs::read(&extracted).unwrap(), b"utf8-ok");
    drop(dir);
}

#[test]
fn webp_rejects_oversized_dimensions_before_rgba_allocation() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("oversized.webp");
    // Minimal RIFF WEBP VP8L header declaring 10000 x 10000 (100 MP > 64 MP limit).
    let bits: u32 = (10_000 - 1) | ((10_000 - 1) << 14);
    let mut bytes = Vec::new();
    bytes.extend_from_slice(b"RIFF");
    bytes.extend_from_slice(&17u32.to_le_bytes());
    bytes.extend_from_slice(b"WEBP");
    bytes.extend_from_slice(b"VP8L");
    bytes.extend_from_slice(&5u32.to_le_bytes());
    bytes.push(0x2f);
    bytes.extend_from_slice(&bits.to_le_bytes());
    std::fs::write(&path, bytes).unwrap();
    let err = quickpeek::image_decode::load_image(&path).unwrap_err();
    assert!(err.contains("分辨率过大"), "unexpected error: {err}");
}

#[test]
fn heic_heif_avif_detection_decoding_and_failure_behavior() {
    use quickpeek::core::Kind;
    for file in [
        "photo.heic",
        "photo.HEIC",
        "photo.heif",
        "photo.HEIF",
        "photo.avif",
        "photo.AVIF",
    ] {
        assert_eq!(core::detect(Path::new(file)), Kind::Image);
    }

    // Real fixtures decoded via Windows WIC when codecs are installed on the host.
    for (fixture, expected_hint) in [
        ("tests/fixtures/formats/sample.avif", "AV1"),
        ("tests/fixtures/formats/sample.heic", "HEIF"),
    ] {
        let path = Path::new(fixture);
        match core::load(path) {
            Ok(doc) => {
                assert_eq!(doc.kind, Kind::Image);
                let (bytes, w, h) = doc.image.expect("decoded image bytes");
                assert!(bytes.starts_with(b"\x89PNG"));
                assert_eq!((w, h), (32, 24));
            }
            Err(err) => {
                assert!(
                    err.contains(expected_hint) && err.contains("Enter"),
                    "Missing-decoder error should guide user: {err}"
                );
            }
        }
    }

    // Corrupt / truncated files must return clear, actionable errors rather than panicking.
    let dir = tempfile::tempdir().unwrap();
    let corrupt_heic = dir.path().join("corrupt.heic");
    std::fs::write(&corrupt_heic, b"not a real heic").unwrap();
    let err = core::load(&corrupt_heic).unwrap_err();
    assert!(err.contains("已损坏"), "corrupt heic error: {err}");

    let truncated_heic = dir.path().join("truncated.heic");
    std::fs::write(&truncated_heic, b"\x00\x00\x00\x18ftypheic\x00\x00\x00\x00mif1heic").unwrap();
    let err = core::load(&truncated_heic).unwrap_err();
    assert!(
        err.contains("HEIC/HEIF") && err.contains("Enter"),
        "truncated heic error: {err}"
    );

    let truncated_avif = dir.path().join("truncated.avif");
    std::fs::write(&truncated_avif, b"\x00\x00\x00\x18ftypavif\x00\x00\x00\x00avifmif1").unwrap();
    let err = core::load(&truncated_avif).unwrap_err();
    assert!(
        err.contains("AVIF") && err.contains("Enter"),
        "truncated avif error: {err}"
    );

    // Sibling discovery includes HEIC/HEIF/AVIF files.
    let sibs = core::siblings(&corrupt_heic);
    assert!(sibs.contains(&truncated_heic));
    assert!(sibs.contains(&truncated_avif));
}
