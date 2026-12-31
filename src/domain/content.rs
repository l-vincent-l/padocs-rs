use pulldown_cmark::{Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use serde::{Deserialize, Serialize};
use uuid::Uuid;
use yrs::{
    Any, Doc, Out, ReadTxn, StateVector, Text, Transact, Update, Xml, XmlElementPrelim,
    XmlElementRef, XmlFragment, XmlOut, XmlTextPrelim, XmlTextRef,
    types::Attrs,
    updates::decoder::Decode,
};

pub const FRAGMENT_NAME: &str = "document-store";
const EXCERPT_LINES: usize = 3;
const EXCERPT_MAX_CHARS: usize = 280;

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct Block {
    pub id: String,
    #[serde(rename = "type")]
    pub kind: String, // paragraph, h1..h6, bullet, numbered, check, quote, code, hr, image
    #[serde(default)]
    pub html: String,
    #[serde(default)]
    pub checked: bool,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub url: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub caption: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub language: Option<String>,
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
            language: None,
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
            language: None,
        }
    }
}

pub fn default_blocks() -> Vec<Block> {
    vec![Block::paragraph("")]
}

/// Reads BlockNote's `XmlFragment("document-store")` (`blockGroup` -> `blockContainer` ->
/// block element + nested children) into a flat list of structured `Block`s for FTS5,
/// excerpts, and server-side exports (Markdown, Typst, DOCX, PDF).
pub fn read_blocks(doc: &Doc) -> Vec<Block> {
    let fragment = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    let txn = doc.transact();
    let mut out = Vec::new();

    for child in fragment.children(&txn) {
        if let XmlOut::Element(group) = child {
            read_block_group(&txn, &group, &mut out);
        }
    }

    if out.is_empty() {
        default_blocks()
    } else {
        out
    }
}

fn read_block_group<T: ReadTxn>(txn: &T, group: &XmlElementRef, out: &mut Vec<Block>) {
    for child in group.children(txn) {
        if let XmlOut::Element(container) = child {
            read_block_container(txn, &container, out);
        }
    }
}

fn read_block_container<T: ReadTxn>(txn: &T, container: &XmlElementRef, out: &mut Vec<Block>) {
    let container_id = get_attr_string(txn, container, "id")
        .unwrap_or_else(|| Uuid::new_v4().to_string());
    let mut children = container.children(txn);

    if let Some(XmlOut::Element(block_el)) = children.next() {
        let tag = block_el.tag().as_ref();
        match tag {
            "table" => {
                // Flatten each table row into a readable paragraph line for search/export
                for row_node in block_el.children(txn) {
                    if let XmlOut::Element(row_el) = row_node {
                        let mut cells = Vec::new();
                        for cell_node in row_el.children(txn) {
                            if let XmlOut::Element(cell_el) = cell_node {
                                let mut cell_text = String::new();
                                for p_node in cell_el.children(txn) {
                                    if let XmlOut::Element(p_el) = p_node {
                                        let inline = read_inline_html(txn, &p_el);
                                        if !inline.is_empty() {
                                            if !cell_text.is_empty() {
                                                cell_text.push(' ');
                                            }
                                            cell_text.push_str(&inline);
                                        }
                                    }
                                }
                                cells.push(cell_text);
                            }
                        }
                        if !cells.is_empty() {
                            out.push(Block::paragraph(cells.join(" | ")));
                        }
                    }
                }
            }
            "image" => {
                let url = get_attr_string(txn, &block_el, "url").and_then(|u| sanitize_url(&u));
                let caption = get_attr_string(txn, &block_el, "caption")
                    .filter(|s| !s.trim().is_empty());
                out.push(Block {
                    id: container_id,
                    kind: "image".to_string(),
                    html: String::new(),
                    checked: false,
                    url,
                    caption,
                    language: None,
                });
            }
            "divider" => {
                out.push(Block {
                    id: container_id,
                    kind: "hr".to_string(),
                    html: String::new(),
                    checked: false,
                    url: None,
                    caption: None,
                    language: None,
                });
            }
            _ => {
                let kind = match tag {
                    "heading" => match get_attr_level(txn, &block_el) {
                        1 => "h1",
                        2 => "h2",
                        3 => "h3",
                        4 => "h4",
                        5 => "h5",
                        _ => "h6",
                    },
                    "bulletListItem" => "bullet",
                    "numberedListItem" => "numbered",
                    "checkListItem" => "check",
                    "quote" => "quote",
                    "codeBlock" => "code",
                    _ => "paragraph",
                };
                let checked = get_attr_bool(txn, &block_el, "checked");
                let language = if kind == "code" {
                    get_attr_string(txn, &block_el, "language").filter(|s| !s.is_empty())
                } else {
                    None
                };
                let html = read_inline_html(txn, &block_el);
                out.push(Block {
                    id: container_id,
                    kind: kind.to_string(),
                    html,
                    checked,
                    url: None,
                    caption: None,
                    language,
                });
            }
        }
    }

    // Recurse into any nested blockGroups
    for nested in children {
        if let XmlOut::Element(nested_group) = nested {
            read_block_group(txn, &nested_group, out);
        }
    }
}

fn read_inline_html<T: ReadTxn>(txn: &T, el: &XmlElementRef) -> String {
    let mut out = String::new();
    for node in el.children(txn) {
        match node {
            XmlOut::Text(xml_text) => {
                render_xml_text(txn, &xml_text, &mut out);
            }
            XmlOut::Element(child_el) => {
                out.push_str(&read_inline_html(txn, &child_el));
            }
            XmlOut::Fragment(_) => {}
        }
    }
    out
}

fn render_xml_text<T: ReadTxn>(txn: &T, text: &XmlTextRef, out: &mut String) {
    for chunk in text.diff(txn, yrs::types::text::YChange::identity) {
        if let Out::Any(Any::String(s)) = chunk.insert {
            let escaped = html_escape(&s);
            let attrs = chunk.attributes.as_deref();
            let bold = has_attr(attrs, "bold");
            let italic = has_attr(attrs, "italic");
            let strike = has_attr(attrs, "strike");
            let code = has_attr(attrs, "code");
            let link_href = get_link_href(attrs);

            if let Some(ref href) = link_href {
                out.push_str("<a href=\"");
                out.push_str(&html_escape(href));
                out.push_str("\" rel=\"noopener noreferrer\">");
            }
            if code {
                out.push_str("<code>");
            }
            if bold {
                out.push_str("<strong>");
            }
            if italic {
                out.push_str("<em>");
            }
            if strike {
                out.push_str("<s>");
            }
            out.push_str(&escaped);
            if strike {
                out.push_str("</s>");
            }
            if italic {
                out.push_str("</em>");
            }
            if bold {
                out.push_str("</strong>");
            }
            if code {
                out.push_str("</code>");
            }
            if link_href.is_some() {
                out.push_str("</a>");
            }
        }
    }
}

fn has_attr(attrs: Option<&Attrs>, name: &str) -> bool {
    attrs.is_some_and(|map| map.keys().any(|k| k.as_ref() == name))
}

fn get_link_href(attrs: Option<&Attrs>) -> Option<String> {
    let map = attrs?;
    for (k, v) in map.iter() {
        if k.as_ref() == "link" {
            if let Any::Map(m) = v
                && let Some(Any::String(href)) = m.get("href")
            {
                return sanitize_url(href);
            }
            if let Any::String(href) = v {
                return sanitize_url(href);
            }
        }
    }
    None
}

fn get_attr_string<T: ReadTxn>(txn: &T, el: &XmlElementRef, key: &str) -> Option<String> {
    for (k, v) in el.attributes(txn) {
        if k == key {
            return match v {
                Out::Any(Any::String(s)) => Some(s.to_string()),
                Out::Any(Any::BigInt(i)) => Some(i.to_string()),
                Out::Any(Any::Number(n)) => Some(n.to_string()),
                Out::Any(Any::Bool(b)) => Some(b.to_string()),
                _ => None,
            };
        }
    }
    None
}

fn get_attr_level<T: ReadTxn>(txn: &T, el: &XmlElementRef) -> i64 {
    for (k, v) in el.attributes(txn) {
        if k == "level" {
            return match v {
                Out::Any(Any::BigInt(i)) => i.clamp(1, 6),
                Out::Any(Any::Number(n)) => (n as i64).clamp(1, 6),
                Out::Any(Any::String(s)) => s.parse::<i64>().unwrap_or(1).clamp(1, 6),
                _ => 1,
            };
        }
    }
    1
}

fn get_attr_bool<T: ReadTxn>(txn: &T, el: &XmlElementRef, key: &str) -> bool {
    for (k, v) in el.attributes(txn) {
        if k == key {
            return match v {
                Out::Any(Any::Bool(b)) => b,
                Out::Any(Any::String(s)) => s.as_ref() == "true",
                _ => false,
            };
        }
    }
    false
}

/// Writes `blocks` into a `yrs::Doc` using BlockNote's `XmlFragment("document-store")`
/// schema (`blockGroup` -> `blockContainer` -> BlockNote block elements), returning the
/// Yjs v1 binary update. Used for Markdown/HTML/txt/zip imports and tests.
pub fn apply_blocks_to_doc(doc: &Doc, blocks: &[Block]) -> Option<Vec<u8>> {
    let sanitized: Vec<Block> = if blocks.is_empty() {
        default_blocks()
    } else {
        blocks.iter().map(sanitize_block).collect()
    };

    let fragment = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    let mut txn = doc.transact_mut();
    let existing_len = fragment.len(&txn);
    if existing_len > 0 {
        fragment.remove_range(&mut txn, 0, existing_len);
    }

    let group = fragment.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
    for b in &sanitized {
        let container = group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        container.insert_attribute(&mut txn, "id", b.id.clone());
        container.insert_attribute(&mut txn, "backgroundColor", "default");
        container.insert_attribute(&mut txn, "textColor", "default");

        let (tag, level_opt) = match b.kind.as_str() {
            "h1" => ("heading", Some(1i64)),
            "h2" => ("heading", Some(2i64)),
            "h3" => ("heading", Some(3i64)),
            "bullet" => ("bulletListItem", None),
            "numbered" => ("numberedListItem", None),
            "check" => ("checkListItem", None),
            "quote" => ("quote", None),
            "code" => ("codeBlock", None),
            "hr" => ("divider", None),
            "image" => ("image", None),
            _ => ("paragraph", None),
        };

        let block_el = container.push_back(&mut txn, XmlElementPrelim::empty(tag));
        if let Some(level) = level_opt {
            block_el.insert_attribute(&mut txn, "level", Any::BigInt(level));
        }
        if b.kind == "check" {
            block_el.insert_attribute(&mut txn, "checked", Any::Bool(b.checked));
        }
        if b.kind == "image" {
            if let Some(ref url) = b.url {
                block_el.insert_attribute(&mut txn, "url", url.clone());
            }
            if let Some(ref cap) = b.caption {
                block_el.insert_attribute(&mut txn, "caption", cap.clone());
            }
        } else if b.kind != "hr" {
            let text_node = block_el.push_back(&mut txn, XmlTextPrelim::new(""));
            insert_inline_html_into_xml_text(&mut txn, &text_node, &b.html);
        }
    }

    let update = txn.encode_update_v1();
    if update.is_empty() { None } else { Some(update) }
}

fn insert_inline_html_into_xml_text(
    txn: &mut yrs::TransactionMut<'_>,
    text_node: &XmlTextRef,
    html: &str,
) {
    // Parse lightweight inline tags (<strong>, <em>, <s>, <code>, <a href="...">) into Yjs text attributes
    let mut bold = false;
    let mut italic = false;
    let mut strike = false;
    let mut code = false;
    let mut link: Option<String> = None;

    let mut buf = String::new();

    let flush = |txn: &mut yrs::TransactionMut<'_>,
                 text_node: &XmlTextRef,
                 buf: &mut String,
                 bold: bool,
                 italic: bool,
                 strike: bool,
                 code: bool,
                 link: &Option<String>| {
        if buf.is_empty() {
            return;
        }
        let plain = html_unescape(buf);
        let pos = text_node.len(txn);
        let mut attrs = Attrs::new();
        if bold {
            attrs.insert("bold".into(), Any::Bool(true));
        }
        if italic {
            attrs.insert("italic".into(), Any::Bool(true));
        }
        if strike {
            attrs.insert("strike".into(), Any::Bool(true));
        }
        if code {
            attrs.insert("code".into(), Any::Bool(true));
        }
        if let Some(href) = link {
            let mut m = std::collections::HashMap::new();
            m.insert("href".to_string(), Any::String(href.clone().into()));
            attrs.insert("link".into(), Any::Map(std::sync::Arc::new(m)));
        }
        text_node.insert_with_attributes(txn, pos, &plain, attrs);
        buf.clear();
    };

    let mut chars = html.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '<' {
            buf.push(c);
            continue;
        }
        flush(txn, text_node, &mut buf, bold, italic, strike, code, &link);
        let mut tag = String::new();
        for tc in chars.by_ref() {
            if tc == '>' {
                break;
            }
            tag.push(tc);
        }
        let lower = tag.trim().to_lowercase();
        match lower.as_str() {
            "strong" | "b" => bold = true,
            "/strong" | "/b" => bold = false,
            "em" | "i" => italic = true,
            "/em" | "/i" => italic = false,
            "s" | "del" => strike = true,
            "/s" | "/del" => strike = false,
            "code" => code = true,
            "/code" => code = false,
            "/a" => link = None,
            "br" | "br/" => buf.push('\n'),
            _ if lower.starts_with("a ") => {
                link = extract_href(tag.trim()).and_then(|u| sanitize_url(&u));
            }
            _ => {}
        }
    }
    flush(txn, text_node, &mut buf, bold, italic, strike, code, &link);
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
        b.kind == "paragraph" && strip_html(&b.html).trim().is_empty()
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
        "paragraph" | "h1" | "h2" | "h3" | "h4" | "h5" | "h6" | "bullet" | "numbered"
        | "check" | "quote" | "code" | "hr" | "image" => b.kind.clone(),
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
        language: b.language.clone(),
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
        } else if lower.starts_with("a ")
            && let Some(href) = extract_href(trimmed)
            && let Some(safe) = sanitize_url(&href)
        {
            out.push_str("<a href=\"");
            out.push_str(&html_escape(&safe));
            out.push_str("\" rel=\"noopener noreferrer\">");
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
                if !in_ordered_list
                    && current_kind.as_deref() != Some("bullet")
                    && current_kind.as_deref() != Some("numbered")
                    && current_kind.as_deref() != Some("check")
                {
                    flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                }
            }
            Event::Start(Tag::BlockQuote(_)) => in_blockquote = true,
            Event::End(TagEnd::BlockQuote(_)) => {
                flush(&mut blocks, &mut current_kind, &mut current_html, &mut current_checked);
                in_blockquote = false;
            }
            Event::Start(Tag::List(start)) => in_ordered_list = start.is_some(),
            Event::End(TagEnd::List(_)) => in_ordered_list = false,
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
                current_html.push_str(&format!(
                    "<a href=\"{}\" rel=\"noopener noreferrer\">",
                    html_escape(&safe)
                ));
            }
            Event::End(TagEnd::Link) => current_html.push_str("</a>"),
            Event::Start(Tag::Image { dest_url, .. }) => {
                in_image = Some((dest_url.to_string(), String::new()));
            }
            Event::End(TagEnd::Image) => {
                if let Some((url, alt)) = in_image.take()
                    && let Some(safe) = sanitize_url(&url)
                {
                    blocks.push(Block {
                        id: Uuid::new_v4().to_string(),
                        kind: "image".to_string(),
                        html: String::new(),
                        checked: false,
                        url: Some(safe),
                        caption: if alt.is_empty() { None } else { Some(alt) },
                        language: None,
                    });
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
            Event::HardBreak => current_html.push_str("<br>"),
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
