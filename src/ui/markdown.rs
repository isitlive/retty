//! Lightweight Rune-native Markdown renderer for the Blackboard task and expanded posts.
//!
//! Strictly single-modality (text + references only, zero WebView, zero image loading or rendering):
//! renders headings, fenced code blocks, blockquotes, unordered/ordered lists, task checkboxes,
//! horizontal rules, and clean wrapped paragraphs. Any Markdown image syntax `![alt](target)` is
//! normalized into an explicit text-only reference label and never rendered as an image.

#[cfg(unix)]
use super::*;

#[derive(Debug, PartialEq, Eq)]
pub(super) enum MdBlock {
    Heading {
        level: u8,
        text: String,
    },
    CodeBlock {
        lang: String,
        code: String,
    },
    Quote(String),
    ListItem {
        marker: String,
        checked: Option<bool>,
        text: String,
    },
    Rule,
    Paragraph(String),
}

/// Single-modality text normalization: strips bold `**...**` markers and converts any
/// Markdown image syntax `![alt](target)` into a plain text reference (never rendering images).
fn strip_inline_markers(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let chars: Vec<char> = input.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        // Strictly single-modality: never embed/render images; surface as a plain text reference.
        if i + 1 < chars.len()
            && chars[i] == '!'
            && chars[i + 1] == '['
            && let Some(close_bracket) = chars[i + 2..].iter().position(|&c| c == ']')
        {
            let after_bracket = i + 2 + close_bracket + 1;
            if after_bracket < chars.len()
                && chars[after_bracket] == '('
                && let Some(close_paren) = chars[after_bracket + 1..].iter().position(|&c| c == ')')
            {
                let alt: String = chars[i + 2..i + 2 + close_bracket].iter().collect();
                let target: String = chars[after_bracket + 1..after_bracket + 1 + close_paren]
                    .iter()
                    .collect();
                let alt = alt.trim();
                let target = target.trim();
                if !alt.is_empty() && !target.is_empty() {
                    out.push_str(&format!("[ref: {alt} ({target})]"));
                } else if !target.is_empty() {
                    out.push_str(&format!("[ref: {target}]"));
                } else if !alt.is_empty() {
                    out.push_str(&format!("[ref: {alt}]"));
                }
                i = after_bracket + 1 + close_paren + 1;
                continue;
            }
        }
        if i + 1 < chars.len()
            && chars[i] == '*'
            && chars[i + 1] == '*'
            && let Some(close) = chars[i + 2..]
                .windows(2)
                .position(|w| w[0] == '*' && w[1] == '*')
        {
            for &c in &chars[i + 2..i + 2 + close] {
                out.push(c);
            }
            i += close + 4;
            continue;
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn parse_ordered_item(trimmed: &str) -> Option<(String, &str)> {
    let dot = trimmed.find(". ")?;
    if dot == 0 || dot > 4 || !trimmed[..dot].bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    Some((
        format!("{}.", &trimmed[..dot]),
        trimmed[dot + 2..].trim_start(),
    ))
}

fn parse_list_item(trimmed: &str) -> Option<(String, Option<bool>, &str)> {
    if let Some(rest) = trimmed
        .strip_prefix("- [x]")
        .or_else(|| trimmed.strip_prefix("- [X]"))
        .or_else(|| trimmed.strip_prefix("* [x]"))
        .or_else(|| trimmed.strip_prefix("* [X]"))
        .filter(|r| r.is_empty() || r.starts_with(' '))
    {
        return Some((String::new(), Some(true), rest.trim_start()));
    }
    if let Some(rest) = trimmed
        .strip_prefix("- [ ]")
        .or_else(|| trimmed.strip_prefix("* [ ]"))
        .filter(|r| r.is_empty() || r.starts_with(' '))
    {
        return Some((String::new(), Some(false), rest.trim_start()));
    }
    if let Some(rest) = trimmed
        .strip_prefix("- ")
        .or_else(|| trimmed.strip_prefix("* "))
        .or_else(|| trimmed.strip_prefix("• "))
    {
        return Some(("•".to_owned(), None, rest.trim_start()));
    }
    let (num, rest) = parse_ordered_item(trimmed)?;
    Some((num, None, rest))
}

fn is_horizontal_rule(trimmed: &str) -> bool {
    trimmed.len() >= 3
        && (trimmed.bytes().all(|b| b == b'-' || b == b' ')
            && trimmed.bytes().filter(|&b| b == b'-').count() >= 3
            || trimmed.bytes().all(|b| b == b'*' || b == b' ')
                && trimmed.bytes().filter(|&b| b == b'*').count() >= 3)
}

pub(super) fn parse_markdown(source: &str) -> Vec<MdBlock> {
    let mut blocks = Vec::new();
    let mut lines = source.lines().peekable();
    let mut para = Vec::new();

    let flush_para = |para: &mut Vec<String>, blocks: &mut Vec<MdBlock>| {
        if !para.is_empty() {
            blocks.push(MdBlock::Paragraph(para.join("\n")));
            para.clear();
        }
    };

    while let Some(line) = lines.next() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            flush_para(&mut para, &mut blocks);
            continue;
        }
        if trimmed.starts_with("```") {
            let fence_len = trimmed.bytes().take_while(|&b| b == b'`').count();
            flush_para(&mut para, &mut blocks);
            let lang = trimmed[fence_len..].trim().to_owned();
            let mut code_lines = Vec::new();
            for next_line in lines.by_ref() {
                let nt = next_line.trim();
                let close_len = nt.bytes().take_while(|&b| b == b'`').count();
                if close_len >= fence_len && nt[close_len..].trim().is_empty() {
                    break;
                }
                code_lines.push(next_line);
            }
            if !code_lines.is_empty() || !lang.is_empty() {
                blocks.push(MdBlock::CodeBlock {
                    lang,
                    code: code_lines.join("\n"),
                });
            }
            continue;
        }
        if is_horizontal_rule(trimmed) {
            flush_para(&mut para, &mut blocks);
            blocks.push(MdBlock::Rule);
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("### ") {
            flush_para(&mut para, &mut blocks);
            blocks.push(MdBlock::Heading {
                level: 3,
                text: strip_inline_markers(rest.trim()),
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("## ") {
            flush_para(&mut para, &mut blocks);
            blocks.push(MdBlock::Heading {
                level: 2,
                text: strip_inline_markers(rest.trim()),
            });
            continue;
        }
        if let Some(rest) = trimmed.strip_prefix("# ") {
            flush_para(&mut para, &mut blocks);
            blocks.push(MdBlock::Heading {
                level: 1,
                text: strip_inline_markers(rest.trim()),
            });
            continue;
        }
        if let Some(rest) = trimmed
            .strip_prefix("> ")
            .or_else(|| (trimmed == ">").then_some(""))
        {
            flush_para(&mut para, &mut blocks);
            let mut quote_lines = vec![strip_inline_markers(rest.trim())];
            while let Some(peek) = lines.peek() {
                let pt = peek.trim();
                if let Some(qrest) = pt.strip_prefix("> ").or_else(|| (pt == ">").then_some("")) {
                    quote_lines.push(strip_inline_markers(qrest.trim()));
                    lines.next();
                } else {
                    break;
                }
            }
            blocks.push(MdBlock::Quote(quote_lines.join("\n")));
            continue;
        }
        if let Some((marker, checked, rest)) = parse_list_item(trimmed) {
            flush_para(&mut para, &mut blocks);
            blocks.push(MdBlock::ListItem {
                marker,
                checked,
                text: rest.to_owned(),
            });
            continue;
        }
        para.push(trimmed.to_owned());
    }
    flush_para(&mut para, &mut blocks);
    blocks
}

#[cfg(unix)]
fn render_inline_text(ui: &Ui, raw: &str, base_color: rune::Color) -> El {
    let trimmed = raw.trim();
    // Standalone inline code line renders in a crisp monospace badge.
    if trimmed.len() >= 2
        && trimmed.starts_with('`')
        && trimmed.ends_with('`')
        && !trimmed[1..trimmed.len() - 1].contains('`')
    {
        return row().w_full().child(
            row()
                .px(6.)
                .py(3.)
                .radius(5.)
                .fill(ui.field_bg)
                .border(1., ui.hairline)
                .min_w(0.)
                .shrink()
                .child(
                    text(trimmed[1..trimmed.len() - 1].to_owned())
                        .font(label_font(12.5, 480.).mono())
                        .color(ui.foreground)
                        .w_full()
                        .wrap_anywhere(),
                ),
        );
    }

    // Highlight leading `**Bold label**` prefix cleanly when present.
    if let Some(rest) = trimmed.strip_prefix("**")
        && let Some(end) = rest.find("**")
        && end > 0
    {
        let lead = &rest[..end];
        let tail = strip_inline_markers(&rest[end + 2..]);
        if tail.trim().is_empty() {
            return text(lead.to_owned())
                .font(label_font(13.5, 650.))
                .color(ui.foreground)
                .w_full()
                .wrap_anywhere();
        }
        return col()
            .w_full()
            .gap(3.)
            .child(
                text(lead.to_owned())
                    .font(label_font(13.5, 640.))
                    .color(ui.foreground)
                    .w_full()
                    .wrap_anywhere(),
            )
            .child(
                text(tail.trim_start_matches([':', '：', ' ']).to_owned())
                    .font(label_font(13.5, 450.))
                    .color(base_color)
                    .w_full()
                    .wrap_anywhere(),
            );
    }

    text(strip_inline_markers(trimmed))
        .font(label_font(13.5, 450.))
        .color(base_color)
        .w_full()
        .wrap_anywhere()
}

#[cfg(unix)]
pub(super) fn render_markdown(ui: &Ui, key_prefix: &str, source: &str) -> El {
    let blocks = parse_markdown(source);
    let mut root = col().key(format!("{key_prefix}-md")).w_full().gap(8.);
    for (idx, block) in blocks.into_iter().enumerate() {
        let key = format!("{key_prefix}-md-{idx}");
        let el =
            match block {
                MdBlock::Heading { level, text: title } => {
                    let (size, weight) = match level {
                        1 => (16., 680.),
                        2 => (14.5, 660.),
                        _ => (13.5, 640.),
                    };
                    text(title)
                        .key(key)
                        .font(label_font(size, weight))
                        .color(ui.foreground)
                        .w_full()
                        .wrap_anywhere()
                }
                MdBlock::CodeBlock { lang, code } => {
                    let mut box_el = col()
                        .key(key)
                        .w_full()
                        .px(12.)
                        .py(9.)
                        .gap(5.)
                        .radius(6.)
                        .fill(ui.field_bg)
                        .border(1., ui.hairline);
                    if !lang.is_empty() {
                        box_el = box_el.child(
                            text(lang)
                                .font(label_font(11.5, 560.).mono())
                                .color(ui.faint),
                        );
                    }
                    box_el.child(
                        text(code)
                            .font(label_font(12.5, 450.).mono())
                            .color(ui.foreground)
                            .w_full()
                            .wrap_anywhere(),
                    )
                }
                MdBlock::Quote(body) => row()
                    .key(key)
                    .w_full()
                    .gap(9.)
                    .child(
                        el().w(2.)
                            .min_h(18.)
                            .radius(1.)
                            .fill(ui.border)
                            .shrink_by(0.),
                    )
                    .child(
                        text(body)
                            .font(label_font(13., 460.))
                            .color(ui.muted)
                            .grow(1.)
                            .min_w(0.)
                            .wrap_anywhere(),
                    ),
                MdBlock::ListItem {
                    marker,
                    checked,
                    text: item,
                } => {
                    let lead = match checked {
                        Some(true) => row().size(16., 18.).center().shrink_by(0.).child(symbol(
                            &CHECK_CIRCLE,
                            13.5,
                            ui.online,
                        )),
                        Some(false) => row()
                            .size(16., 18.)
                            .center()
                            .shrink_by(0.)
                            .child(el().size(11., 11.).radius(3.).border(1.25, ui.muted)),
                        None => row().min_w(14.).h(18.).center_y().shrink_by(0.).child(
                            text(marker)
                                .font(label_font(12., 600.).mono())
                                .color(ui.muted),
                        ),
                    };
                    row().key(key).w_full().gap(6.).child(lead).child(
                        col().grow(1.).min_w(0.).child(render_inline_text(
                            ui,
                            &item,
                            if checked == Some(true) {
                                ui.muted
                            } else {
                                ui.foreground.alpha(0.92)
                            },
                        )),
                    )
                }
                MdBlock::Rule => el().key(key).w_full().h(1.).fill(ui.hairline),
                MdBlock::Paragraph(body) => col().key(key).w_full().child(render_inline_text(
                    ui,
                    &body,
                    ui.foreground.alpha(0.92),
                )),
            };
        root = root.child(el);
    }
    root
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_headings_code_blocks_lists_checkboxes_quotes_and_rules() {
        let src = "\
# Title
## Section
> quoted line 1
> quoted line 2
- [x] Done task
- [ ] Open task
1. Ordered item
```rust
fn main() {}
```
---
Plain **bold** text";
        let blocks = parse_markdown(src);
        assert_eq!(blocks.len(), 9);
        assert_eq!(
            blocks[0],
            MdBlock::Heading {
                level: 1,
                text: "Title".into()
            }
        );
        assert_eq!(
            blocks[1],
            MdBlock::Heading {
                level: 2,
                text: "Section".into()
            }
        );
        assert_eq!(
            blocks[2],
            MdBlock::Quote("quoted line 1\nquoted line 2".into())
        );
        assert_eq!(
            blocks[3],
            MdBlock::ListItem {
                marker: String::new(),
                checked: Some(true),
                text: "Done task".into()
            }
        );
        assert_eq!(
            blocks[4],
            MdBlock::ListItem {
                marker: String::new(),
                checked: Some(false),
                text: "Open task".into()
            }
        );
        assert_eq!(
            blocks[5],
            MdBlock::ListItem {
                marker: "1.".into(),
                checked: None,
                text: "Ordered item".into()
            }
        );
        assert_eq!(
            blocks[6],
            MdBlock::CodeBlock {
                lang: "rust".into(),
                code: "fn main() {}".into()
            }
        );
        assert_eq!(blocks[7], MdBlock::Rule);
        assert_eq!(blocks[8], MdBlock::Paragraph("Plain **bold** text".into()));
        assert_eq!(
            strip_inline_markers("Plain **bold** text"),
            "Plain bold text"
        );
    }

    #[test]
    fn images_stay_strictly_text_only_references() {
        assert_eq!(
            strip_inline_markers("See ![capture](docs/screen.png) for details"),
            "See [ref: capture (docs/screen.png)] for details"
        );
        assert_eq!(
            strip_inline_markers("![](file:///tmp/a.png)"),
            "[ref: file:///tmp/a.png]"
        );
        let blocks = parse_markdown("![diagram](arch.svg)");
        assert_eq!(
            blocks,
            vec![MdBlock::Paragraph("![diagram](arch.svg)".into())]
        );
    }

    #[test]
    fn parses_four_backtick_fences_and_eol_checkboxes() {
        let src = "\
````markdown
```rust
fn nested() {}
```
````
```
```
- [x]
- [ ]";
        let blocks = parse_markdown(src);
        assert_eq!(
            blocks,
            vec![
                MdBlock::CodeBlock {
                    lang: "markdown".into(),
                    code: "```rust\nfn nested() {}\n```".into(),
                },
                MdBlock::ListItem {
                    marker: String::new(),
                    checked: Some(true),
                    text: String::new(),
                },
                MdBlock::ListItem {
                    marker: String::new(),
                    checked: Some(false),
                    text: String::new(),
                },
            ]
        );
    }
}
