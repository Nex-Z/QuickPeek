use quickpeek::core::{self, Kind};
use std::path::Path;

#[test]
fn new_formats() {
    for (file, kind) in [
        ("sound.WAV", Kind::Audio),
        ("index.htm", Kind::Html),
        ("data.csv", Kind::Csv),
        ("data.XLSX", Kind::Spreadsheet),
    ] {
        assert_eq!(core::detect(Path::new(file)), kind);
    }
}

#[test]
fn csv_quoted_fields_and_embedded_newlines() {
    let path = std::env::temp_dir().join(format!("quickpeek-csv-{}.csv", std::process::id()));
    let source = "name,note\r\nAlice,\"hello, world\"\r\nBob,\"line1\nline2\"\r\n";
    std::fs::write(&path, source).unwrap();
    let doc = core::load(&path).unwrap();
    let preview = doc.preview.as_ref().unwrap().0.clone();
    let html = std::fs::read_to_string(preview.with_extension("data.js")).unwrap();
    assert!(html.contains("hello, world"));
    assert!(html.contains("line1\\nline2"));
    assert!(html.contains("\"total\":3"));
    assert_eq!(std::fs::read_to_string(&path).unwrap(), source);
    drop(doc);
    assert!(!preview.exists());
    std::fs::remove_file(path).unwrap();
}

#[test]
fn html_cannot_escape_reader_payload() {
    let path = std::env::temp_dir().join(format!("quickpeek-html-{}.html", std::process::id()));
    std::fs::write(
        &path,
        "</script><script>window.injection=true</script><h1>Heading</h1>",
    )
    .unwrap();
    let doc = core::load(&path).unwrap();
    let html = std::fs::read_to_string(&doc.preview.as_ref().unwrap().0).unwrap();
    assert!(!html.contains("<script>window.injection"));
    let data =
        std::fs::read_to_string(doc.preview.as_ref().unwrap().0.with_extension("data.js")).unwrap();
    assert!(data.contains("<h1>Heading</h1>"));
    std::fs::remove_file(path).unwrap();
}

#[test]
fn markdown_retains_heading_and_list_structure() {
    let doc = core::load(Path::new("tests/fixtures/readme.md")).unwrap();
    let html =
        std::fs::read_to_string(doc.preview.as_ref().unwrap().0.with_extension("data.js")).unwrap();
    assert!(html.contains("<h1>"));
    assert!(html.contains("<li>"));
}

#[test]
fn image_dimensions_and_path_independent_decoding() {
    let doc = core::load(Path::new("tests/fixtures/prototype.png")).unwrap();
    let (bytes, w, h) = doc.image.unwrap();
    assert!(bytes.starts_with(b"\x89PNG"));
    assert!(w > 0 && h > 0);
}

#[test]
fn markdown_mermaid_and_latex_prepare_isolated_sandbox_only_when_needed() {
    let dir = tempfile::tempdir().unwrap();

    // Plain Markdown without Mermaid or LaTeX must NOT write a sandbox file.
    let plain = dir.path().join("plain.md");
    std::fs::write(&plain, "# Plain\n\nPrice is $5 and $10, range $5-$10, code `$x$`.\n").unwrap();
    let plain_doc = core::load(&plain).unwrap();
    let plain_preview = plain_doc.preview.as_ref().unwrap();
    assert!(
        !plain_preview.0.with_extension("sandbox.html").exists(),
        "Plain Markdown should not emit sandbox.html"
    );
    let plain_data = std::fs::read_to_string(plain_preview.0.with_extension("data.js")).unwrap();
    assert!(plain_data.contains(r#""sandbox":null"#));
    assert!(plain_data.contains("$5 and $10"));
    assert!(plain_data.contains("$5-$10"));

    // Markdown with Mermaid + inline/block LaTeX writes sandbox.html and cleans it up on drop.
    let rich = dir.path().join("rich.md");
    let source = concat!(
        "# 混合测试\n\n",
        "行内公式 $E = mc^2$ 与 $a_1 + b_2$。\n\n",
        "[link](https://example.test/$build$/notes \"title $t$\") 和 <https://example.test/$auto$/p>。\n\n",
        "$$\n\\frac{a}{b}\n$$\n\n",
        "金额：$10（含税）和$20（不含税），转义 \\$y\\$，代码 `$z$`。\n\n",
        "    $indented_code$\n\n",
        "```mermaid\nflowchart LR\n  A[中文节点] --> B[结束]\n```\n"
    );
    std::fs::write(&rich, source).unwrap();
    let rich_doc = core::load(&rich).unwrap();
    let preview_path = rich_doc.preview.as_ref().unwrap().0.clone();
    let sandbox_path = preview_path.with_extension("sandbox.html");
    assert!(sandbox_path.is_file(), "Markdown with Mermaid/LaTeX must emit sandbox.html");
    let sandbox_html = std::fs::read_to_string(&sandbox_path).unwrap();
    assert!(sandbox_html.contains("default-src 'none'"));
    assert!(sandbox_html.contains("connect-src 'none'"));
    let data_js = std::fs::read_to_string(preview_path.with_extension("data.js")).unwrap();
    assert!(data_js.contains("qp-mermaid"));
    assert!(data_js.contains("qp-math-inline"));
    assert!(data_js.contains("qp-math-block"));
    assert!(data_js.contains("https://example.test/$build$/notes"));
    assert!(data_js.contains("https://example.test/$auto$/p"));
    assert!(!data_js.contains("QPMATH"));
    assert!(data_js.contains("$10（含税）和$20（不含税）"));
    assert!(data_js.contains("<code>$z$</code>"));
    assert!(!data_js.contains(r#"data-math=\"indented_code\""#));
    assert_eq!(rich_doc.source, source);
    drop(rich_doc);
    assert!(!sandbox_path.exists(), "sandbox.html must be cleaned up on drop");
}

#[test]
fn markdown_pagination_keeps_mermaid_and_math_blocks_intact() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("large.md");
    let mut text = String::from("# 第一页\n\n$x + 1$\n\n```mermaid\nflowchart LR\n  A --> B\n```\n\n");
    for i in 0..220 {
        text.push_str(&format!(
            "第 {i} 段：{}\n\n",
            "用于触发大文档分页的测试内容。".repeat(80)
        ));
    }
    text.push_str("## 末页\n\n$$a^2 + b^2 = c^2$$\n\n```mermaid\nsequenceDiagram\n  A->>B: hi\n```\n");
    assert!(text.len() > 512 * 1024);
    std::fs::write(&path, &text).unwrap();
    let doc = core::load(&path).unwrap();
    let data_js =
        std::fs::read_to_string(doc.preview.as_ref().unwrap().0.with_extension("data.js")).unwrap();
    let payload: serde_json::Value = serde_json::from_str(
        data_js
            .strip_prefix("const data = ")
            .unwrap()
            .trim_end()
            .trim_end_matches(';'),
    )
    .unwrap();
    let pages = payload["rendered_pages"].as_array().unwrap();
    assert!(pages.len() >= 2);
    assert!(pages[0].as_str().unwrap().contains("qp-mermaid"));
    assert!(pages[0].as_str().unwrap().contains("qp-math-inline"));
    assert!(pages.last().unwrap().as_str().unwrap().contains("qp-mermaid"));
    assert!(pages.last().unwrap().as_str().unwrap().contains("qp-math-block"));
}
