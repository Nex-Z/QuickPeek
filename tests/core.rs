use quickpeek::core::{self, Kind};
use std::path::Path;

#[test]
fn json_preview_preserves_file_and_precision() {
    let path = Path::new("tests/fixtures/example.json");
    let before = std::fs::read(path).unwrap();
    let d = core::load(path).unwrap();
    assert_eq!(d.kind, Kind::Json);
    assert!(d.text.contains("123456789012345678901234567890"));
    assert!(d.text.lines().count() > 5);
    assert_eq!(std::fs::read(path).unwrap(), before);
    assert!(d.preview.as_ref().unwrap().0.is_file());
    assert_eq!(d.source.as_bytes(), before.as_slice());
}
#[test]
fn malformed_json_stays_readable() {
    let d = core::load(Path::new("tests/fixtures/invalid.json")).unwrap();
    assert!(d.notice.contains("JSON 格式错误"));
    assert!(d.text.contains(",}"));
}
#[test]
fn code_and_navigation() {
    let p = Path::new("tests/fixtures/example.rs");
    let d = core::load(p).unwrap();
    assert_eq!(d.kind, Kind::Code);
    assert!(
        d.lines.is_empty(),
        "Highlighting must not block file loading"
    );
    assert!(d.preview.is_some());
    assert!(core::siblings(p).contains(&p.into()));
}
#[test]
fn bounded_large_text_and_binary_rejection() {
    let folder = std::env::temp_dir().join(format!("quickpeek-test-{}", std::process::id()));
    std::fs::create_dir_all(&folder).unwrap();
    let large = folder.join("large.txt");
    std::fs::write(&large, vec![b'a'; core::TEXT_LIMIT as usize + 100]).unwrap();
    let d = core::load(&large).unwrap();
    assert_eq!(d.text.len(), core::TEXT_LIMIT as usize);
    assert!(d.notice.contains("16 MB"));
    let binary = folder.join("binary.txt");
    std::fs::write(&binary, [0, 1, 2, 3]).unwrap();
    assert!(core::load(&binary).is_err());
    std::fs::write(&large, "中".repeat(core::TEXT_LIMIT as usize / 3 + 20)).unwrap();
    let unicode = core::load(&large).unwrap();
    assert!(unicode.text.chars().all(|c| c == '中'));
    assert!(core::load_cancellable(&large, || true).is_err());
    std::fs::remove_file(large).unwrap();
    std::fs::remove_file(binary).unwrap();
    std::fs::remove_dir(folder).unwrap();
}
#[test]
fn directory_preview_lists_only_immediate_children_and_sorts_folders_first() {
    let root = tempfile::tempdir().unwrap();
    let dir = root.path().join("album.png");
    std::fs::create_dir(&dir).unwrap();
    std::fs::create_dir(dir.join("nested")).unwrap();
    std::fs::write(dir.join("nested/hidden.txt"), "nested").unwrap();
    std::fs::write(dir.join("a.txt"), "text").unwrap();
    let doc = quickpeek::core::load(&dir).unwrap();
    assert_eq!(doc.kind, quickpeek::core::Kind::Folder);
    assert_eq!(doc.children.len(), 2);
    assert!(doc.children[0].directory);
    assert_eq!(doc.children[0].path, dir.join("nested"));
    assert_eq!(doc.children[1].path, dir.join("a.txt"));
}

#[test]
fn display_size_uses_kb_through_gb() {
    for (bytes, expected) in [
        (0, "0 KB"),
        (1, "<0.1 KB"),
        (512, "0.5 KB"),
        (1024, "1 KB"),
        ((1 << 20) - 1, "1023.9 KB"),
        (1 << 20, "1 MB"),
        ((1 << 30) - 1, "1023.9 MB"),
        (1 << 30, "1 GB"),
        (1 << 40, "1024 GB"),
    ] {
        assert_eq!(quickpeek::core::size(bytes), expected);
    }
}

#[test]
fn explorer_order_preserves_custom_sort_filtering_and_fallback() {
    let root = tempfile::tempdir().unwrap();
    let a = root.path().join("a_old.txt");
    let b = root.path().join("b_mid.png");
    let c = root.path().join("c_new.md");
    let sub = root.path().join("sub");
    std::fs::create_dir(&sub).unwrap();
    let d = sub.join("d_nested.json");
    let unknown = root.path().join("ignored.bin");
    for p in [&a, &b, &c, &d, &unknown] {
        std::fs::write(p, "data").unwrap();
    }

    // Simulate Explorer descending-by-date / size / multi-folder search order with unknown & duplicate entries.
    let raw = vec![
        c.clone(),
        unknown.clone(),
        d.clone(),
        a.clone(),
        c.clone(), // duplicate
    ];
    let filtered = core::filter_explorer_order(&c, &raw).unwrap();
    assert_eq!(
        filtered,
        vec![
            core::strip_verbatim_prefix(&c),
            core::strip_verbatim_prefix(&d),
            core::strip_verbatim_prefix(&a),
        ]
    );
    assert_eq!(
        core::step_navigation(&filtered, &c, 1).unwrap(),
        core::strip_verbatim_prefix(&d)
    );
    assert_eq!(
        core::step_navigation(&filtered, &c, -1).unwrap(),
        core::strip_verbatim_prefix(&a)
    );

    // Missing selected item MUST be rejected (returns None) so resolve_navigation_list falls back safely.
    assert!(core::filter_explorer_order(&b, &raw).is_none());
    let missing_fallback = core::resolve_navigation_list(&b, Some(&raw));
    assert_eq!(
        missing_fallback,
        vec![
            core::normalize_path(&a),
            core::normalize_path(&b),
            core::normalize_path(&c),
        ]
    );

    // Filtered down to a single matching file must stay single-item (do not expand to all siblings).
    let single = core::resolve_navigation_list(&b, Some(std::slice::from_ref(&b)));
    assert_eq!(single, vec![core::strip_verbatim_prefix(&b)]);
    assert!(core::step_navigation(&single, &b, 1).is_none());

    // Direct open (None) safely falls back to alphabetical directory siblings.
    let fallback = core::resolve_navigation_list(&b, None);
    assert_eq!(
        fallback,
        vec![
            core::normalize_path(&a),
            core::normalize_path(&b),
            core::normalize_path(&c),
        ]
    );

    // Deleted target in nav list is skipped cleanly.
    std::fs::remove_file(&d).unwrap();
    assert_eq!(
        core::step_navigation(&filtered, &c, 1).unwrap(),
        core::strip_verbatim_prefix(&a)
    );

    // Bounded stdin framing round-trip and malformed/oversized rejection (no temp files on disk).
    let framed = core::encode_nav_frame(&filtered).unwrap();
    let decoded = core::decode_nav_frame(&mut std::io::Cursor::new(&framed)).unwrap();
    assert_eq!(decoded, filtered);
    let oversized_header = ((core::MAX_NAV_PAYLOAD_BYTES as u32) + 1).to_le_bytes();
    assert!(core::decode_nav_frame(&mut std::io::Cursor::new(oversized_header)).is_none());
    assert!(core::decode_nav_frame(&mut std::io::Cursor::new(0u32.to_le_bytes())).is_none());
}

#[test]
fn save_png_atomically_protects_source_video_and_leaves_no_temp_files() {
    let dir = tempfile::tempdir().unwrap();
    let video = dir.path().join("clip.mp4");
    std::fs::write(&video, b"original-video-bytes").unwrap();

    // Exact path and Windows case-variant overwrite of source video must both be refused.
    assert!(core::save_png_atomically(&video, Some(&video), b"PNGDATA").is_err());
    let upper_video = dir.path().join("CLIP.MP4");
    assert!(core::save_png_atomically(&upper_video, Some(&video), b"PNGDATA").is_err());
    assert_eq!(std::fs::read(&video).unwrap(), b"original-video-bytes");

    // Atomic create + atomic replace of a destination PNG leaves no temp files behind.
    let dest = dir.path().join("frame.png");
    core::save_png_atomically(&dest, Some(&video), b"png-v1").unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"png-v1");

    core::save_png_atomically(&dest, Some(&video), b"png-v2-updated").unwrap();
    assert_eq!(std::fs::read(&dest).unwrap(), b"png-v2-updated");

    let entries: Vec<_> = std::fs::read_dir(dir.path())
        .unwrap()
        .filter_map(Result::ok)
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .collect();
    assert_eq!(entries.len(), 2, "unexpected leftover temp files: {entries:?}");
}

#[test]
fn image_rotation_and_dpi_actual_100_geometry() {
    use quickpeek::image_decode::{
        ImageScaleMode, Rotation, compute_image_geometry, rgba_to_bgra, rotate_rgba,
    };

    // 2x3 image with distinct pixel markers at each corner.
    let mut pixels = Vec::new();
    for y in 0u8..3 {
        for x in 0u8..2 {
            pixels.extend_from_slice(&[x * 100 + 10, y * 50 + 20, 200, 255]);
        }
    }
    let (r90, w90, h90) = rotate_rgba(&pixels, 2, 3, Rotation::Deg90).unwrap();
    assert_eq!((w90, h90), (3, 2));
    // Original top-left (0,0) moves to top-right (2,0) on 90° CW.
    assert_eq!(&r90[(2 * 4)..(3 * 4)], &[10, 20, 200, 255]);

    let (r180, w180, h180) = rotate_rgba(&r90, w90, h90, Rotation::Deg90).unwrap();
    assert_eq!((w180, h180), (2, 3));
    let (r270, w270, h270) = rotate_rgba(&r180, w180, h180, Rotation::Deg90).unwrap();
    assert_eq!((w270, h270), (3, 2));
    let (r360, w360, h360) = rotate_rgba(&r270, w270, h270, Rotation::Deg90).unwrap();
    assert_eq!((w360, h360), (2, 3));
    assert_eq!(r360, pixels);

    let bgra = rgba_to_bgra(&[10, 20, 30, 40]);
    assert_eq!(bgra, vec![30, 20, 10, 40]);

    // Verify exact 100% physical pixels across common Windows DPI scales and rotations.
    for dpi in [1.0, 1.25, 1.5, 1.75, 2.0, 3.0] {
        let g0 = compute_image_geometry(
            (1920, 1080),
            Rotation::Deg0,
            (960.0, 600.0),
            dpi,
            ImageScaleMode::ActualPixels,
            false,
        );
        assert!((g0.logical_w * dpi - 1920.0).abs() < 1e-6);
        assert!((g0.logical_h * dpi - 1080.0).abs() < 1e-6);
        assert!((g0.physical_percent - 100.0).abs() < 1e-6);

        let g90 = compute_image_geometry(
            (1920, 1080),
            Rotation::Deg90,
            (960.0, 600.0),
            dpi,
            ImageScaleMode::ActualPixels,
            true,
        );
        assert!((g90.logical_w * dpi - 1080.0).abs() < 1e-6);
        assert!((g90.logical_h * dpi - 1920.0).abs() < 1e-6);
        assert!((g90.physical_percent - 100.0).abs() < 1e-6);

        let fit = compute_image_geometry(
            (1920, 1080),
            Rotation::Deg90,
            (960.0, 600.0),
            dpi,
            ImageScaleMode::Fit,
            false,
        );
        assert!(fit.logical_w <= 960.0 + 1e-6);
        assert!(fit.logical_h <= 600.0 + 1e-6);
    }
}

#[test]
fn millisecond_time_formatting_and_frame_filenames() {
    assert_eq!(core::format_time_ms(0.0, false), "00:00.000");
    assert_eq!(core::format_time_ms(-3.5, false), "00:00.000");
    assert_eq!(core::format_time_ms(f64::NAN, false), "00:00.000");
    assert_eq!(core::format_time_ms(1.0 / 24.0, false), "00:00.042");
    assert_eq!(core::format_time_ms(0.9999, false), "00:01.000");
    assert_eq!(core::format_time_ms(4.0, false), "00:04.000");
    assert_eq!(core::format_time_ms(65.1234, false), "01:05.123");
    assert_eq!(core::format_time_ms(3661.005, false), "01:01:01.005");
    assert_eq!(core::format_time_ms(4.0, true), "00:00:04.000");

    let name = core::frame_filename(Path::new(r"D:\clips\sample.mp4"), 4.0416667);
    assert_eq!(name, "sample_00-04.042.png");
    assert!(!name.contains(':'));
}
