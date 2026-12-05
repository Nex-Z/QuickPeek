use base64::Engine;
use pulldown_cmark::{CodeBlockKind, Event, LinkType, Options, Parser, Tag, TagEnd};
use std::{ops::Range, path::Path};

pub const MERMAID_MAX_BYTES: usize = 32 * 1024;
pub const MERMAID_MAX_DIAGRAMS: usize = 100;
pub const MATH_MAX_BYTES: usize = 16 * 1024;
pub const MATH_MAX_EXPRESSIONS: usize = 500;
const PAGE_THRESHOLD_BYTES: usize = 512 * 1024;
const BLOCKS_PER_PAGE: usize = 160;

pub struct MarkdownRender {
    pub rendered: String,
    pub rendered_pages: Vec<String>,
    pub has_mermaid: bool,
    pub has_math: bool,
}

struct MathSlot {
    tex: String,
    display: bool,
}

fn escape_html(value: &str) -> String {
    let mut out = String::with_capacity(value.len());
    for ch in value.chars() {
        match ch {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '"' => out.push_str("&quot;"),
            '\'' => out.push_str("&#39;"),
            _ => out.push(ch),
        }
    }
    out
}

fn local_image(document: &Path, source: &str) -> Option<String> {
    let base = std::fs::canonicalize(document.parent()?).ok()?;
    let target = std::fs::canonicalize(base.join(source)).ok()?;
    if !target.starts_with(&base) || target.metadata().ok()?.len() > 8 * 1024 * 1024 {
        return None;
    }
    let mime = match target.extension()?.to_str()?.to_ascii_lowercase().as_str() {
        "png" => "image/png",
        "jpg" | "jpeg" => "image/jpeg",
        "gif" => "image/gif",
        "webp" => "image/webp",
        _ => return None,
    };
    Some(format!(
        "data:{mime};base64,{}",
        base64::engine::general_purpose::STANDARD.encode(std::fs::read(target).ok()?)
    ))
}

fn is_mermaid_info(info: &str) -> bool {
    info.split_whitespace()
        .next()
        .is_some_and(|lang| lang.eq_ignore_ascii_case("mermaid"))
}

fn choose_sentinel(text: &str) -> String {
    let mut salt = 0u32;
    loop {
        let candidate = if salt == 0 {
            "\u{E000}QPMATH:".to_string()
        } else {
            format!("\u{E000}QPMATH{salt}:")
        };
        if !text.contains(&candidate) {
            return candidate;
        }
        salt += 1;
    }
}

fn merge_ranges(mut ranges: Vec<Range<usize>>) -> Vec<Range<usize>> {
    ranges.retain(|r| r.start < r.end);
    ranges.sort_by_key(|r| (r.start, r.end));
    let mut merged: Vec<Range<usize>> = Vec::with_capacity(ranges.len());
    for range in ranges {
        if let Some(last) = merged.last_mut()
            && range.start <= last.end
        {
            last.end = last.end.max(range.end);
        } else {
            merged.push(range);
        }
    }
    merged
}

fn subtract_ranges(allowed: Vec<Range<usize>>, protected: Vec<Range<usize>>) -> Vec<Range<usize>> {
    let allowed = merge_ranges(allowed);
    let protected = merge_ranges(protected);
    let mut result = Vec::with_capacity(allowed.len());
    let mut p_idx = 0usize;

    for allow in allowed {
        let mut cursor = allow.start;
        while p_idx < protected.len() && protected[p_idx].end <= cursor {
            p_idx += 1;
        }
        let mut scan = p_idx;
        while scan < protected.len() && protected[scan].start < allow.end {
            let prot = &protected[scan];
            if prot.start > cursor {
                result.push(cursor..prot.start.min(allow.end));
            }
            cursor = cursor.max(prot.end);
            if cursor >= allow.end {
                break;
            }
            scan += 1;
        }
        if cursor < allow.end {
            result.push(cursor..allow.end);
        }
    }
    result
}

/// Use `pulldown_cmark` offsets on the original Markdown to compute the exact
/// byte ranges that represent Markdown text contexts, excluding reference
/// definitions, code blocks, inline code, raw HTML, autolinks, images, and
/// link destinations/titles.
fn text_context_ranges(text: &str, options: Options) -> Vec<Range<usize>> {
    struct LinkFrame {
        range: Range<usize>,
        is_autolink: bool,
        last_child_end: Option<usize>,
    }

    let mut allowed = Vec::new();
    let mut protected = Vec::new();
    let mut depth = 0usize;
    let mut link_stack: Vec<LinkFrame> = Vec::new();

    for (event, range) in Parser::new_ext(text, options).into_offset_iter() {
        let is_closing_link = matches!(event, Event::End(TagEnd::Link));
        if !is_closing_link && let Some(frame) = link_stack.last_mut() {
            frame.last_child_end = Some(
                frame
                    .last_child_end
                    .map_or(range.end, |prev| prev.max(range.end)),
            );
        }

        match event {
            Event::Start(Tag::Paragraph)
            | Event::Start(Tag::Heading { .. })
            | Event::Start(Tag::BlockQuote(_))
            | Event::Start(Tag::List(_))
            | Event::Start(Tag::Table(_)) => {
                if depth == 0 {
                    allowed.push(range);
                }
                depth += 1;
            }
            Event::Start(Tag::CodeBlock(_)) => {
                protected.push(range);
                depth += 1;
            }
            Event::Start(Tag::Image { .. }) => {
                // HTML <img alt="..." src="..." title="..."> cannot hold math nodes.
                protected.push(range);
                depth += 1;
            }
            Event::Start(Tag::Link { link_type, .. }) => {
                let is_autolink = matches!(link_type, LinkType::Autolink | LinkType::Email);
                if is_autolink {
                    protected.push(range.clone());
                }
                link_stack.push(LinkFrame {
                    range,
                    is_autolink,
                    last_child_end: None,
                });
                depth += 1;
            }
            Event::Start(_) => {
                depth += 1;
            }
            Event::End(TagEnd::Link) => {
                depth = depth.saturating_sub(1);
                if let Some(frame) = link_stack.pop() {
                    if !frame.is_autolink {
                        let tail_start = frame
                            .last_child_end
                            .unwrap_or(frame.range.start)
                            .min(frame.range.end);
                        if tail_start < frame.range.end {
                            protected.push(tail_start..frame.range.end);
                        }
                    }
                    if let Some(parent) = link_stack.last_mut() {
                        parent.last_child_end = Some(
                            parent
                                .last_child_end
                                .map_or(frame.range.end, |prev| prev.max(frame.range.end)),
                        );
                    }
                }
            }
            Event::End(_) => {
                depth = depth.saturating_sub(1);
            }
            Event::Code(_) | Event::Html(_) | Event::InlineHtml(_) => {
                protected.push(range);
            }
            _ => {}
        }
    }

    subtract_ranges(allowed, protected)
}

fn line_end(bytes: &[u8], start: usize, limit: usize) -> usize {
    let mut i = start;
    while i < limit && bytes[i] != b'\n' {
        i += 1;
    }
    if i < limit { i + 1 } else { i }
}

fn is_blank_line(line: &[u8]) -> bool {
    line.iter()
        .all(|b| matches!(b, b' ' | b'\t' | b'\r' | b'\n'))
}

fn find_display_math_end(text: &str, open_end: usize, range_end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let scan_limit = range_end.min(open_end.saturating_add(MATH_MAX_BYTES + 4096));
    let mut i = open_end;
    while i + 1 < scan_limit {
        if bytes[i] == b'\\' && i + 1 < scan_limit {
            i += 2;
            continue;
        }
        if bytes[i] == b'$' && bytes[i + 1] == b'$' {
            return Some(i);
        }
        i += 1;
    }
    None
}

fn find_inline_math_end(text: &str, open_pos: usize, range_end: usize) -> Option<usize> {
    let bytes = text.as_bytes();
    let content_start = open_pos + 1;
    if content_start >= range_end {
        return None;
    }
    let first_ch = text.get(content_start..range_end)?.chars().next()?;
    if first_ch.is_whitespace() || first_ch == '$' {
        return None;
    }
    let before_open = text.get(..open_pos).and_then(|s| s.chars().next_back());
    if before_open.is_some_and(|c| c.is_ascii_digit() || c == '$') {
        return None;
    }
    // Reject currency prefixes like `US$5`, `CA$10`.
    if before_open.is_some_and(|c| c.is_ascii_alphabetic()) && first_ch.is_ascii_digit() {
        return None;
    }

    let scan_limit = range_end.min(content_start.saturating_add(MATH_MAX_BYTES + 256));
    let mut i = content_start;
    while i < scan_limit {
        if bytes[i] == b'\\' && i + 1 < scan_limit {
            i += 2;
            continue;
        }
        if bytes[i] == b'\n' {
            let next_start = i + 1;
            let next_end = line_end(bytes, next_start, scan_limit);
            if next_start < scan_limit && is_blank_line(&bytes[next_start..next_end]) {
                return None;
            }
            i += 1;
            continue;
        }
        if bytes[i] == b'$' {
            if bytes.get(i + 1) == Some(&b'$') {
                return None;
            }
            let inner = text.get(content_start..i)?;
            if inner.is_empty() || inner.trim().is_empty() {
                return None;
            }
            let last_ch = inner.chars().next_back()?;
            if last_ch.is_whitespace() {
                return None;
            }
            let after_close = text.get(i + 1..).and_then(|s| s.chars().next());
            // Reject currency ranges/pairs like `$5-$10`, `($5/$10)`, `$10（含税）和$20`.
            if after_close.is_some_and(|c| c.is_ascii_digit() || c == '$') {
                return None;
            }
            // Reject embedded identifier patterns like `foo$bar$baz`.
            if before_open.is_some_and(|c| c.is_ascii_alphanumeric())
                && after_close.is_some_and(|c| c.is_ascii_alphanumeric())
            {
                return None;
            }
            // Reject shell/variable lists like `$PATH/$HOME` or `$A-$B`, while
            // allowing unambiguous adjacent words like `$n$th` and `$x$s`.
            if after_close.is_some_and(|c| c.is_ascii_alphabetic())
                && matches!(last_ch, '/' | '\\' | '-' | '+' | ',' | ';' | ':')
            {
                return None;
            }
            return Some(i);
        }
        i += 1;
    }
    None
}

/// Extract valid inline and display LaTeX strictly inside Markdown text-context
/// byte ranges computed from `pulldown_cmark` so URLs, titles, reference
/// definitions, autolinks, raw HTML attributes, images, and code are never altered.
fn preprocess_math(text: &str, options: Options) -> (String, String, Vec<MathSlot>) {
    if !text.contains('$') {
        return (text.to_owned(), String::new(), Vec::new());
    }
    let allowed = text_context_ranges(text, options);
    if allowed.is_empty() {
        return (text.to_owned(), String::new(), Vec::new());
    }

    let sentinel = choose_sentinel(text);
    let mut out = String::with_capacity(text.len());
    let mut slots = Vec::new();
    let bytes = text.as_bytes();
    let mut cursor = 0usize;

    for range in allowed {
        if range.start > cursor {
            out.push_str(&text[cursor..range.start]);
        }
        let mut i = range.start;
        while i < range.end {
            let b = bytes[i];
            if b == b'\\' && i + 1 < range.end {
                let next_ch = text[i + 1..range.end].chars().next().unwrap();
                let adv = 1 + next_ch.len_utf8();
                out.push_str(&text[i..i + adv]);
                i += adv;
                continue;
            }
            if b == b'$' {
                if i + 1 < range.end && bytes[i + 1] == b'$' {
                    if let Some(close) = find_display_math_end(text, i + 2, range.end) {
                        let inner = &text[i + 2..close];
                        if !inner.trim().is_empty() {
                            let idx = slots.len();
                            slots.push(MathSlot {
                                tex: inner.to_owned(),
                                display: true,
                            });
                            out.push_str(&sentinel);
                            out.push_str(&idx.to_string());
                            out.push('\u{E001}');
                            i = close + 2;
                            continue;
                        }
                    }
                    out.push_str("$$");
                    i += 2;
                    continue;
                }
                if let Some(close) = find_inline_math_end(text, i, range.end) {
                    let inner = &text[i + 1..close];
                    let idx = slots.len();
                    slots.push(MathSlot {
                        tex: inner.to_owned(),
                        display: false,
                    });
                    out.push_str(&sentinel);
                    out.push_str(&idx.to_string());
                    out.push('\u{E001}');
                    i = close + 1;
                    continue;
                }
                out.push('$');
                i += 1;
                continue;
            }
            let ch = text[i..range.end].chars().next().unwrap();
            out.push(ch);
            i += ch.len_utf8();
        }
        cursor = range.end;
    }

    if cursor < text.len() {
        out.push_str(&text[cursor..]);
    }
    (out, sentinel, slots)
}

fn render_mermaid_block(source: &str, count: &mut usize, has_mermaid: &mut bool) -> String {
    let escaped = escape_html(source);
    if source.trim().is_empty() {
        return format!(r#"<pre><code class="language-mermaid">{escaped}</code></pre>"#);
    }
    if source.len() > MERMAID_MAX_BYTES {
        return format!(
            r#"<div class="qp-mermaid qp-mermaid-limit"><pre class="qp-mermaid-source"><code class="language-mermaid">{escaped}</code></pre><div class="qp-mermaid-note">Mermaid 图表源码超过 32 KB 上限，已显示源码</div></div>"#
        );
    }
    if *count >= MERMAID_MAX_DIAGRAMS {
        return format!(
            r#"<div class="qp-mermaid qp-mermaid-limit"><pre class="qp-mermaid-source"><code class="language-mermaid">{escaped}</code></pre><div class="qp-mermaid-note">文档中 Mermaid 图表数量超过上限，已显示源码</div></div>"#
        );
    }
    *count += 1;
    *has_mermaid = true;
    format!(
        r#"<div class="qp-mermaid" data-mermaid="1"><pre class="qp-mermaid-source"><code class="language-mermaid">{escaped}</code></pre></div>"#
    )
}

fn render_math_html(
    tex: &str,
    display: bool,
    count: &mut usize,
    has_math: &mut bool,
) -> String {
    let escaped = escape_html(tex);
    let delimiter = if display { "$$" } else { "$" };
    let mode_class = if display {
        "qp-math-block"
    } else {
        "qp-math-inline"
    };
    let mode = if display { "display" } else { "inline" };
    if tex.len() > MATH_MAX_BYTES || *count >= MATH_MAX_EXPRESSIONS {
        let note = if tex.len() > MATH_MAX_BYTES {
            "公式长度超过 16 KB 上限，已显示源码"
        } else {
            "文档公式数量超过上限，已显示源码"
        };
        return format!(
            r#"<span class="qp-math {mode_class} qp-math-limit" title="{note}"><code class="qp-math-source">{delimiter}{escaped}{delimiter}</code></span>"#
        );
    }
    *count += 1;
    *has_math = true;
    format!(
        r#"<span class="qp-math {mode_class}" data-math-mode="{mode}" data-math="{escaped}"><code class="qp-math-source">{delimiter}{escaped}{delimiter}</code></span>"#
    )
}

fn expand_math_placeholders<'a>(
    text: &str,
    sentinel: &str,
    slots: &[MathSlot],
    math_count: &mut usize,
    has_math: &mut bool,
    out: &mut Vec<Event<'a>>,
) {
    let mut rest = text;
    while let Some(pos) = rest.find(sentinel) {
        if pos > 0 {
            out.push(Event::Text(rest[..pos].to_owned().into()));
        }
        let after_sentinel = &rest[pos + sentinel.len()..];
        if let Some(end_pos) = after_sentinel.find('\u{E001}')
            && let Ok(idx) = after_sentinel[..end_pos].parse::<usize>()
            && let Some(slot) = slots.get(idx)
        {
            let html = render_math_html(&slot.tex, slot.display, math_count, has_math);
            out.push(Event::Html(html.into()));
            rest = &after_sentinel[end_pos + '\u{E001}'.len_utf8()..];
        } else {
            out.push(Event::Text(sentinel.to_owned().into()));
            rest = after_sentinel;
        }
    }
    if !rest.is_empty() {
        out.push(Event::Text(rest.to_owned().into()));
    }
}

pub fn render(
    path: &Path,
    text: &str,
    cancelled: &impl Fn() -> bool,
) -> Result<MarkdownRender, String> {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let (prepared, sentinel, math_slots) = preprocess_math(text, options);

    let mut has_mermaid = false;
    let mut has_math = false;
    let mut mermaid_count = 0usize;
    let mut math_count = 0usize;
    let paginate = text.len() > PAGE_THRESHOLD_BYTES;

    let mut rendered = String::new();
    let mut rendered_pages = Vec::new();
    let mut page_events: Vec<Event<'_>> = Vec::new();
    let mut depth = 0usize;
    let mut blocks = 0usize;

    let mut in_mermaid = false;
    let mut mermaid_source = String::new();

    for event in Parser::new_ext(&prepared, options) {
        if cancelled() {
            return Err("预览已取消".into());
        }

        if in_mermaid {
            match event {
                Event::Text(chunk) => mermaid_source.push_str(&chunk),
                Event::End(TagEnd::CodeBlock) => {
                    in_mermaid = false;
                    let html =
                        render_mermaid_block(&mermaid_source, &mut mermaid_count, &mut has_mermaid);
                    mermaid_source.clear();
                    page_events.push(Event::Html(html.into()));
                    if depth == 0 {
                        blocks += 1;
                    }
                }
                _ => {}
            }
            if paginate && depth == 0 && blocks >= BLOCKS_PER_PAGE {
                let mut page = String::new();
                pulldown_cmark::html::push_html(&mut page, page_events.drain(..));
                rendered_pages.push(page);
                blocks = 0;
            }
            continue;
        }

        match event {
            Event::Start(Tag::CodeBlock(CodeBlockKind::Fenced(ref info)))
                if is_mermaid_info(info) =>
            {
                in_mermaid = true;
                mermaid_source.clear();
                continue;
            }
            Event::Start(Tag::Image {
                link_type,
                dest_url,
                title,
                id,
            }) => {
                let dest_url = local_image(path, &dest_url)
                    .map(Into::into)
                    .unwrap_or(dest_url);
                depth += 1;
                page_events.push(Event::Start(Tag::Image {
                    link_type,
                    dest_url,
                    title,
                    id,
                }));
            }
            Event::Text(chunk) if !math_slots.is_empty() && chunk.contains(&sentinel) => {
                expand_math_placeholders(
                    &chunk,
                    &sentinel,
                    &math_slots,
                    &mut math_count,
                    &mut has_math,
                    &mut page_events,
                );
            }
            other => {
                match &other {
                    Event::Start(_) => depth += 1,
                    Event::End(_) => {
                        depth = depth.saturating_sub(1);
                        if depth == 0 {
                            blocks += 1;
                        }
                    }
                    _ => {}
                }
                page_events.push(other);
            }
        }

        if paginate && depth == 0 && blocks >= BLOCKS_PER_PAGE {
            let mut page = String::new();
            pulldown_cmark::html::push_html(&mut page, page_events.drain(..));
            rendered_pages.push(page);
            blocks = 0;
        }
    }

    if in_mermaid && !mermaid_source.is_empty() {
        let html = render_mermaid_block(&mermaid_source, &mut mermaid_count, &mut has_mermaid);
        page_events.push(Event::Html(html.into()));
    }

    if paginate {
        if !page_events.is_empty() {
            let mut page = String::new();
            pulldown_cmark::html::push_html(&mut page, page_events.into_iter());
            rendered_pages.push(page);
        }
    } else {
        pulldown_cmark::html::push_html(&mut rendered, page_events.into_iter());
    }

    Ok(MarkdownRender {
        rendered,
        rendered_pages,
        has_mermaid,
        has_math,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn render_md(md: &str) -> MarkdownRender {
        render(Path::new("tests/fixtures/readme.md"), md, &|| false).unwrap()
    }

    #[test]
    fn recognizes_mermaid_fences_and_enforces_size_limit() {
        let md = "```mermaid\nflowchart LR\n  A[开始] --> B[结束]\n```\n\n```rust\nfn main() {}\n```";
        let out = render_md(md);
        assert!(out.has_mermaid);
        assert!(!out.has_math);
        assert!(out.rendered.contains(r#"class="qp-mermaid" data-mermaid="1""#));
        assert!(out.rendered.contains("A[开始] --&gt; B[结束]"));
        assert!(out.rendered.contains(r#"class="language-rust""#));

        let huge = format!("```mermaid\nflowchart LR\n{}\n```", "A-->B\n".repeat(7000));
        let limited = render_md(&huge);
        assert!(!limited.has_mermaid);
        assert!(limited.rendered.contains("qp-mermaid-limit"));
        assert!(limited.rendered.contains("超过 32 KB"));
    }

    #[test]
    fn preserves_urls_titles_ref_defs_autolinks_images_and_raw_html_attributes() {
        let md = concat!(
            "[link](https://example.test/$build$/notes \"title $t$\")\n\n",
            "[$x$](https://example.test/$var$/item)\n\n",
            "[ref-link][r1]\n\n",
            "[r1]: https://example.test/$ref$/notes \"ref $r$\"\n\n",
            "<https://example.test/$auto$/path>\n\n",
            "![alt $img$](https://example.test/$pic$/a.png \"img $title$\")\n\n",
            "<a href=\"https://example.test/$raw$/\" title=\"$attr$\">inner $y$</a>\n"
        );
        let out = render_md(md);
        assert!(out.has_math);
        assert!(!out.rendered.contains("QPMATH"), "placeholder leaked: {}", out.rendered);
        assert!(!out.rendered.contains("%EE%80%80"), "encoded sentinel leaked: {}", out.rendered);

        assert!(out.rendered.contains(r#"href="https://example.test/$build$/notes""#));
        assert!(out.rendered.contains(r#"title="title $t$""#));
        assert!(out.rendered.contains(r#"href="https://example.test/$var$/item""#));
        assert!(out.rendered.contains(r#"data-math-mode="inline" data-math="x""#));
        assert!(out.rendered.contains(r#"href="https://example.test/$ref$/notes""#));
        assert!(out.rendered.contains(r#"title="ref $r$""#));
        assert!(out.rendered.contains(r#"href="https://example.test/$auto$/path">https://example.test/$auto$/path</a>"#));
        assert!(out.rendered.contains(r#"src="https://example.test/$pic$/a.png""#));
        assert!(out.rendered.contains(r#"alt="alt $img$""#));
        assert!(out.rendered.contains(r#"title="img $title$""#));
        assert!(out.rendered.contains(r#"<a href="https://example.test/$raw$/" title="$attr$">inner "#));
        assert!(out.rendered.contains(r#"data-math-mode="inline" data-math="y""#));
    }

    #[test]
    fn preserves_markdown_formatting_with_currency_and_inline_code_and_allows_adjacent_words() {
        let md = concat!(
            "It costs $5 and uses `$foo` in code.\n\n",
            "It costs $5 and **bold** $10.\n\n",
            "The $n$th element and all $x$s, plus value=$y$ and 公式$a_1 + b_2$结果。\n\n",
            "Embedded foo$bar$baz and shell $PATH/$HOME stay literal.\n"
        );
        let out = render_md(md);
        assert!(out.has_math);
        assert!(out.rendered.contains("It costs $5 and uses <code>$foo</code> in code."));
        assert!(out.rendered.contains("It costs $5 and <strong>bold</strong> $10."));
        assert!(out.rendered.contains(r#"data-math-mode="inline" data-math="n""#));
        assert!(out.rendered.contains(r#"data-math-mode="inline" data-math="x""#));
        assert!(out.rendered.contains(r#"data-math-mode="inline" data-math="y""#));
        assert!(out.rendered.contains(r#"data-math-mode="inline" data-math="a_1 + b_2""#));
        assert!(out.rendered.contains("foo$bar$baz"));
        assert!(out.rendered.contains("$PATH/$HOME"));
        assert!(!out.rendered.contains(r#"data-math="bar""#));
        assert!(!out.rendered.contains(r#"data-math="PATH/""#));
    }

    #[test]
    fn parses_inline_and_block_latex_while_preserving_dollars_and_code() {
        let md = concat!(
            "行内公式 $E = mc^2$ 与下标 $a_1 + b_2$。\n\n",
            "$$\n\\frac{-b \\pm \\sqrt{b^2 - 4ac}}{2a}\n$$\n\n",
            "价格 $5 and $10，区间 $5-$10，单个金额 $12.50，比例 ($5/$10)，货币 US$5 与 CA$10。\n\n",
            "转义 \\$x + y\\$，行内代码 `$x + y$`，环境变量 $PATH/$HOME。\n\n",
            "```bash\necho \"$x + y\" && echo \"$$z$$\"\n```\n"
        );
        let out = render_md(md);
        assert!(out.has_math);
        assert!(!out.has_mermaid);
        assert!(out.rendered.contains(r#"data-math-mode="inline" data-math="E = mc^2""#));
        assert!(out.rendered.contains(r#"data-math-mode="inline" data-math="a_1 + b_2""#));
        assert!(out.rendered.contains(r#"data-math-mode="display""#));
        assert!(out.rendered.contains(r"\frac{-b \pm \sqrt{b^2 - 4ac}}{2a}"));

        assert!(out.rendered.contains("$5 and $10"));
        assert!(out.rendered.contains("$5-$10"));
        assert!(out.rendered.contains("$12.50"));
        assert!(out.rendered.contains("($5/$10)"));
        assert!(out.rendered.contains("US$5"));
        assert!(out.rendered.contains("CA$10"));
        assert!(out.rendered.contains("$x + y$"));
        assert!(out.rendered.contains("<code>$x + y$</code>"));
        assert!(out.rendered.contains("$PATH/$HOME"));
        assert!(!out.rendered.contains(r#"data-math="5-"#));
        assert!(!out.rendered.contains(r#"data-math="5/"#));
        assert!(!out.rendered.contains(r#"data-math="x + y""#));
        assert!(!out.rendered.contains(r#"data-math="z""#));
    }

    #[test]
    fn enforces_math_bounds() {
        let huge = format!("$${}$$", "x+".repeat(10_000));
        let out = render_md(&huge);
        assert!(!out.has_math);
        assert!(out.rendered.contains("qp-math-limit"));
    }
}
