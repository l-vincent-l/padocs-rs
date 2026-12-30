use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use yrs::{Doc, GetString, ReadTxn, StateVector, Text, Transact, Update, updates::decoder::Decode};

const TEXT_KEY: &str = "content";
const EXCERPT_LINES: usize = 3;
const EXCERPT_MAX_CHARS: usize = 280;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Block {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String, // paragraph, h1, h2, h3, bullet, numbered, check, quote, code, hr, image
    #[serde(default)]
    pub html: String,
    #[serde(default)]
    pub checked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
}

impl Block {
    pub fn paragraph(html: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            kind: "paragraph".to_string(),
            html: html.into(),
            checked: false,
            url: None,
            caption: None,
        }
    }

    pub fn new(kind: impl Into<String>, html: impl Into<String>) -> Self {
        Self {
            id: Uuid::new_v4().to_string(),
            kind: kind.into(),
            html: html.into(),
            checked: false,
            url: None,
            caption: None,
        }
    }
}

pub fn default_blocks() -> Vec<Block> {
    vec![Block::paragraph("")]
}

pub fn read_blocks(doc: &Doc) -> Vec<Block> {
    let text = doc.get_or_insert_text(TEXT_KEY);
    let txn = doc.transact();
    let raw = text.get_string(&txn);
    if raw.trim().is_empty() {
        return default_blocks();
    }
    serde_json::from_str::<Vec<Block>>(&raw).unwrap_or_else(|_| vec![Block::paragraph(html_escape(&raw))])
}

/// Applies a new block list to `doc` using a minimal diff on the Yrs Text CRDT,
/// returning the compact Yrs v1 binary update (or None if unchanged).
pub fn apply_blocks_to_doc(doc: &Doc, blocks: &[Block]) -> Option<Vec<u8>> {
    let sanitized: Vec<Block> = if blocks.is_empty() {
        default_blocks()
    } else {
        blocks.iter().map(sanitize_block).collect()
    };
    let next_json = serde_json::to_string(&sanitized).ok()?;
    let text = doc.get_or_insert_text(TEXT_KEY);
    let mut txn = doc.transact_mut();
    let current = text.get_string(&txn);
    if current == next_json {
        return None;
    }

    let old_chars: Vec<char> = current.chars().collect();
    let new_chars: Vec<char> = next_json.chars().collect();

    let mut prefix = 0;
    let min_len = old_chars.len().min(new_chars.len());
    while prefix < min_len && old_chars[prefix] == new_chars[prefix] {
        prefix += 1;
    }

    let mut suffix = 0;
    while suffix < (min_len - prefix)
        && old_chars[old_chars.len() - 1 - suffix] == new_chars[new_chars.len() - 1 - suffix]
    {
        suffix += 1;
    }

    let delete_len = old_chars.len() - prefix - suffix;
    if delete_len > 0 {
        text.remove_range(&mut txn, prefix as u32, delete_len as u32);
    }

    let insert_slice = &new_chars[prefix..new_chars.len() - suffix];
    if !insert_slice.is_empty() {
        let inserted: String = insert_slice.iter().collect();
        text.insert(&mut txn, prefix as u32, &inserted);
    }

    let update = txn.encode_update_v1();
    if update.is_empty() { None } else { Some(update) }
}

pub fn decode_doc_from_updates(snapshot: Option<&[u8]>, updates: &[Vec<u8>]) -> Doc {
    let doc = Doc::new();
    let mut txn = doc.transact_mut();
    if let Some(snap) = snapshot
        && let Ok(u) = Update::decode_v1(snap)
    {
        let _ = txn.apply_update(u);
    }
    for raw in updates {
        if let Ok(u) = Update::decode_v1(raw) {
            let _ = txn.apply_update(u);
        }
    }
    drop(txn);
    doc
}

pub fn encode_full_state(doc: &Doc) -> Vec<u8> {
    let txn = doc.transact();
    txn.encode_state_as_update_v1(&StateVector::default())
}

pub fn blocks_to_plain_text(blocks: &[Block]) -> String {
    let mut lines = Vec::new();
    for b in blocks {
        if b.kind == "image" {
            if let Some(cap) = &b.caption
                && !cap.trim().is_empty()
            {
                lines.push(cap.trim().to_string());
            }
            continue;
        }
        let plain = strip_html(&b.html);
        let trimmed = plain.trim();
        if !trimmed.is_empty() {
            lines.push(trimmed.to_string());
        }
    }
    lines.join("\n")
}

pub fn blocks_is_empty(blocks: &[Block]) -> bool {
    blocks.iter().all(|b| {
        if b.kind == "image" {
            return b.url.as_deref().unwrap_or("").is_empty();
        }
        if b.kind == "hr" {
            return false;
        }
        strip_html(&b.html).trim().is_empty()
    })
}

pub fn blocks_to_excerpt(blocks: &[Block]) -> Option<String> {
    let text = blocks_to_plain_text(blocks);
    if text.is_empty() {
        return None;
    }
    let joined = text
        .lines()
        .take(EXCERPT_LINES)
        .collect::<Vec<_>>()
        .join("\n");
    let clipped: String = joined.chars().take(EXCERPT_MAX_CHARS).collect();
    if clipped.trim().is_empty() {
        None
    } else {
        Some(clipped)
    }
}

pub fn sanitize_block(b: &Block) -> Block {
    let valid_kind = match b.kind.as_str() {
        "paragraph" | "h1" | "h2" | "h3" | "bullet" | "numbered" | "check" | "quote" | "code"
        | "hr" | "image" => b.kind.clone(),
        _ => "paragraph".to_string(),
    };
    let id = if b.id.trim().is_empty() {
        Uuid::new_v4().to_string()
    } else {
        b.id.chars().take(64).collect()
    };
    let url = b.url.as_ref().and_then(|u| sanitize_url(u));
    Block {
        id,
        kind: valid_kind,
        html: sanitize_inline_html(&b.html),
        checked: b.checked,
        url,
        caption: b.caption.as_ref().map(|c| c.chars().take(500).collect()),
    }
}

fn sanitize_url(raw: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.starts_with('/')
        || trimmed.starts_with("http://")
        || trimmed.starts_with("https://")
    {
        Some(trimmed.to_string())
    } else {
        None
    }
}

/// Conservative inline HTML sanitizer: keeps only safe formatting tags (`<b>`, `<strong>`,
/// `<i>`, `<em>`, `<u>`, `<s>`, `<code>`, `<br>`, `<a href="...">`).
pub fn sanitize_inline_html(input: &str) -> String {
    let mut out = String::with_capacity(input.len());
    let mut chars = input.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '<' {
            out.push(c);
            continue;
        }
        let mut tag = String::new();
        for tc in chars.by_ref() {
            if tc == '>' {
                break;
            }
            tag.push(tc);
        }
        let trimmed = tag.trim();
        let lower = trimmed.to_lowercase();
        if matches!(
            lower.as_str(),
            "b" | "/b"
                | "strong"
                | "/strong"
                | "i"
                | "/i"
                | "em"
                | "/em"
                | "u"
                | "/u"
                | "s"
                | "/s"
                | "del"
                | "/del"
                | "code"
                | "/code"
                | "br"
                | "br/"
                | "/a"
        ) {
            out.push('<');
            out.push_str(&lower);
            out.push('>');
        } else if lower.starts_with("a ") {
            if let Some(href) = extract_href(trimmed)
                && let Some(safe) = sanitize_url(&href)
            {
                out.push_str("<a href=\"");
                out.push_str(&html_escape(&safe));
                out.push_str("\" rel=\"noopener noreferrer\">");
            }
        }
    }
    out
}

fn extract_href(tag: &str) -> Option<String> {
    let lower = tag.to_lowercase();
    let idx = lower.find("href=")?;
    let rest = &tag[idx + 5..];
    if let Some(stripped) = rest.strip_prefix('"') {
        let end = stripped.find('"')?;
        Some(stripped[..end].to_string())
    } else if let Some(stripped) = rest.strip_prefix('\'') {
        let end = stripped.find('\'')?;
        Some(stripped[..end].to_string())
    } else {
        let end = rest.find(char::is_whitespace).unwrap_or(rest.len());
        Some(rest[..end].to_string())
    }
}

pub fn strip_html(html: &str) -> String {
    let mut out = String::with_capacity(html.len());
    let mut in_tag = false;
    for ch in html.chars() {
        match ch {
            '<' => in_tag = true,
            '>' => in_tag = false,
            _ if !in_tag => out.push(ch),
            _ => {}
        }
    }
    html_unescape(&out)
}

pub fn html_escape(s: &str) -> String {
    s.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub fn html_unescape(s: &str) -> String {
    s.replace("&nbsp;", " ")
        .replace("&quot;", "\"")
        .replace("&#39;", "'")
        .replace("&lt;", "<")
        .replace("&gt;", ">")
        .replace("&amp;", "&")
}

/// Converts Markdown text to structured Padocs blocks.
pub fn markdown_to_blocks(md: &str) -> Vec<Block> {
    let mut opts = Options::empty();
    opts.insert(Options::ENABLE_STRIKETHROUGH);
    opts.insert(Options::ENABLE_TASKLISTS);
    opts.insert(Options::ENABLE_TABLES);

    let parser = Parser::new_ext(md, opts);
    let mut blocks: Vec<Block> = Vec::new();
    let mut current_kind: Option<String> = None;
    let mut current_html = String::new();
    let mut current_checked = false;
    let mut in_ordered_list = false;
    let mut in_blockquote = false;
    let mut in_code_block = false;
    let mut in_image: Option<(String, String)> = None;

    let flush = |blocks: &mut Vec<Block>,
                 kind: &mut Option<String>,
                 html: &mut String,
                 checked: &mut bool| {
        if let Some(k) = kind.take() {
            let mut b = Block::new(k, std::mem::take(html));
            b.checked = *checked;
            *checked = false;
            blocks.push(b);
        }
    };

    for event in parser {
        match event {
            Event::Start(Tag::Heading { level, .. }) => {
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                let k = match level {
                    HeadingLevel::H1 => "h1",
                    HeadingLevel::H2 => "h2",
                    _ => "h3",
                };
                current_kind = Some(k.to_string());
            }
            Event::End(TagEnd::Heading(_)) => {
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
            }
            Event::Start(Tag::Paragraph) => {
                if current_kind.is_none() {
                    current_kind = Some(if in_blockquote { "quote" } else { "paragraph" }.to_string());
                }
            }
            Event::End(TagEnd::Paragraph) => {
                if !in_ordered_list && current_kind.as_deref() != Some("bullet") && current_kind.as_deref() != Some("numbered") && current_kind.as_deref() != Some("check") {
                    flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                }
            }
            Event::Start(Tag::BlockQuote(_)) => {
                in_blockquote = true;
            }
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                in_blockquote = false;
            }
            Event::Start(Tag::List(start)) => {
                in_ordered_list = start.is_some();
            }
            Event::End(TagEnd::List(_)) => {
                in_ordered_list = false;
            }
            Event::Start(Tag::Item) => {
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                current_kind = Some(if in_ordered_list { "numbered" } else { "bullet" }.to_string());
            }
            Event::End(TagEnd::Item) => {
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
            }
            Event::TaskListMarker(checked) => {
                current_kind = Some("check".to_string());
                current_checked = checked;
            }
            Event::Start(Tag::CodeBlock(_)) => {
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                in_code_block = true;
                current_kind = Some("code".to_string());
            }
            Event::End(TagEnd::CodeBlock) => {
                if current_html.ends_with('\n') {
                    current_html.pop();
                }
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                in_code_block = false;
            }
            Event::Start(Tag::Strong) => current_html.push_str("<strong>"),
            Event::End(TagEnd::Strong) => current_html.push_str("</strong>"),
            Event::Start(Tag::Emphasis) => current_html.push_str("<em>"),
            Event::End(TagEnd::Emphasis) => current_html.push_str("</em>"),
            Event::Start(Tag::Strikethrough) => current_html.push_str("<s>"),
            Event::End(TagEnd::Strikethrough) => current_html.push_str("</s>"),
            Event::Start(Tag::Link { dest_url, .. }) => {
                let safe = sanitize_url(&dest_url).unwrap_or_else(|| dest_url.to_string());
                current_html.push_str(&format!("<a href=\"{}\" rel=\"noopener noreferrer\">", html_escape(&safe)));
            }
            Event::End(TagEnd::Link) => current_html.push_str("</a>"),
            Event::Start(Tag::Image { dest_url, .. }) => {
                in_image = Some((dest_url.to_string(), String::new()));
            }
            Event::End(TagEnd::Image) => {
                if let Some((url, alt)) = in_image.take() {
                    if let Some(safe) = sanitize_url(&url) {
                        blocks.push(Block {
                            id: Uuid::new_v4().to_string(),
                            kind: "image".to_string(),
                            html: String::new(),
                            checked: false,
                            url: Some(safe),
                            caption: if alt.is_empty() { None } else { Some(alt) },
                        });
                    }
                }
            }
            Event::Text(t) => {
                if let Some((_, ref mut alt)) = in_image {
                    alt.push_str(&t);
                } else {
                    if current_kind.is_none() {
                        current_kind = Some("paragraph".to_string());
                    }
                    current_html.push_str(&html_escape(&t));
                }
            }
            Event::Code(c) => {
                if current_kind.is_none() {
                    current_kind = Some("paragraph".to_string());
                }
                current_html.push_str("<code>");
                current_html.push_str(&html_escape(&c));
                current_html.push_str("</code>");
            }
            Event::SoftBreak => {
                if in_code_block {
                    current_html.push('\n');
                } else {
                    current_html.push(' ');
                }
            }
            Event::HardBreak => {
                current_html.push_str("<br>");
            }
            Event::Rule => {
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                blocks.push(Block::new("hr", ""));
            }
            _ => {}
        }
    }

    flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
    if blocks.is_empty() {
        default_blocks()
    } else {
        blocks
    }
}

pub fn plain_text_to_blocks(text: &str) -> Vec<Block> {
    let blocks: Vec<Block> = text
        .lines()
        .map(|l| Block::paragraph(html_escape(l)))
        .collect();
    if blocks.is_empty() {
        default_blocks()
    } else {
        blocks
    }
}
