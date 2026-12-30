use std::{
    collections::HashMap,
    io::{Cursor, Read},
    path::Path,
};

use zip::ZipArchive;

use crate::{
    db::{Db, now_iso},
    domain::{
        content::{
            Block, blocks_to_excerpt, blocks_to_plain_text, html_escape, markdown_to_blocks,
            plain_text_to_blocks,
        },
        documents::{DocumentSummary, create_document, save_excerpt_and_auto_title},
        files::upload_image,
        history::save_initial_blocks,
        tags::{attach_tag_unchecked, normalize_label},
    },
};

const MAX_IMPORT_DOCS: usize = 1000;
const MAX_SINGLE_FILE_BYTES: usize = 2 * 1024 * 1024;

#[allow(dead_code)]
#[derive(Debug, Default)]
pub struct ImportResult {
    pub root_document_id: Option<String>,
    pub imported_count: usize,
    pub skipped_count: usize,
}

#[derive(Debug, Default)]
struct FrontMatter {
    title: Option<String>,
    tags: Vec<String>,
    body: String,
}

/// Parses YAML frontmatter (`--- ... ---`) or Logseq top properties (`title:: ...`, `tags:: ...`).
fn parse_frontmatter(raw: &str) -> FrontMatter {
    let mut fm = FrontMatter::default();
    let trimmed = raw.trim_start_matches('\u{feff}');

    if let Some(rest) = trimmed.strip_prefix("---\n").or_else(|| trimmed.strip_prefix("---\r\n")) {
        if let Some(end_idx) = rest.find("\n---") {
            let yaml = &rest[..end_idx];
            let after = &rest[end_idx + 4..];
            let after = after.strip_prefix('\r').unwrap_or(after);
            let after = after.strip_prefix('\n').unwrap_or(after);
            parse_yaml_subset(yaml, &mut fm);
            fm.body = after.to_string();
            return fm;
        }
    }

    // Check Logseq properties at top of file
    let mut lines = trimmed.lines().peekable();
    let mut consumed = false;
    while let Some(&line) = lines.peek() {
        if let Some((k, v)) = line.split_once("::") {
            let key = k.trim().to_lowercase();
            if key == "title" {
                let val = v.trim().trim_matches('"').trim_matches('\'');
                if !val.is_empty() {
                    fm.title = Some(val.to_string());
                }
                lines.next();
                consumed = true;
                continue;
            } else if key == "tags" || key == "tag" {
                fm.tags.extend(parse_tag_values(v));
                lines.next();
                consumed = true;
                continue;
            }
        }
        break;
    }

    if consumed {
        fm.body = lines.collect::<Vec<_>>().join("\n");
    } else {
        fm.body = trimmed.to_string();
    }
    fm
}

fn parse_yaml_subset(yaml: &str, fm: &mut FrontMatter) {
    let mut in_tags_list = false;
    for line in yaml.lines() {
        let t = line.trim();
        if in_tags_list {
            if let Some(item) = t.strip_prefix("- ") {
                fm.tags.extend(parse_tag_values(item));
                continue;
            } else if !t.is_empty() {
                in_tags_list = false;
            }
        }
        if let Some((k, v)) = t.split_once(':') {
            let key = k.trim().to_lowercase();
            let val = v.trim();
            if key == "title" {
                let clean = val.trim_matches('"').trim_matches('\'').trim();
                if !clean.is_empty() {
                    fm.title = Some(clean.to_string());
                }
            } else if key == "tags" || key == "tag" {
                if val.is_empty() {
                    in_tags_list = true;
                } else {
                    fm.tags.extend(parse_tag_values(val));
                }
            }
        }
    }
}

fn parse_tag_values(raw: &str) -> Vec<String> {
    let inner = raw.trim().trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .filter_map(|part| {
            let cleaned = part
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_start_matches("[[")
                .trim_end_matches("]]")
                .trim_start_matches('#');
            normalize_label(cleaned)
        })
        .collect()
}

/// Drops Notion's trailing 32-hex ID suffix from filenames when present.
fn clean_title_from_stem(stem: &str) -> String {
    let trimmed = stem.trim();
    if trimmed.len() > 33 {
        let candidate = &trimmed[trimmed.len() - 32..];
        let sep = trimmed.as_bytes()[trimmed.len() - 33];
        if sep == b' ' && candidate.bytes().all(|b| b.is_ascii_hexdigit()) {
            return trimmed[..trimmed.len() - 33].trim().to_string();
        }
    }
    trimmed.to_string()
}

pub fn import_single_file(
    db: &Db,
    user_id: &str,
    filename: &str,
    bytes: &[u8],
    parent_id: Option<&str>,
) -> Result<Option<DocumentSummary>, String> {
    let ext = Path::new(filename)
        .extension()
        .and_then(|e| e.to_str())
        .unwrap_or("")
        .to_lowercase();

    if ext == "zip" {
        let res = import_zip_archive(db, user_id, filename, bytes)?;
        if let Some(root_id) = res.root_document_id {
            return Ok(crate::domain::documents::get_document(db, user_id, &root_id)
                .map_err(|e| e.to_string())?);
        }
        return Ok(None);
    }

    if bytes.len() > MAX_SINGLE_FILE_BYTES {
        return Err("File too large".to_string());
    }

    let stem = Path::new(filename)
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("Untitled");
    let raw_text = String::from_utf8_lossy(bytes).to_string();

    let (title, tags, blocks) = match ext.as_str() {
        "md" | "markdown" => {
            let fm = parse_frontmatter(&raw_text);
            let title = fm.title.unwrap_or_else(|| clean_title_from_stem(stem));
            let blocks = markdown_to_blocks(&fm.body);
            (title, fm.tags, blocks)
        }
        "html" | "htm" => {
            let title = clean_title_from_stem(stem);
            let stripped = crate::domain::content::strip_html(&raw_text);
            let blocks = plain_text_to_blocks(&stripped);
            (title, Vec::new(), blocks)
        }
        "txt" => {
            let title = clean_title_from_stem(stem);
            let blocks = plain_text_to_blocks(&raw_text);
            (title, Vec::new(), blocks)
        }
        _ => return Ok(None),
    };

    let doc = create_document(db, user_id, Some(&title), parent_id).map_err(|e| e.to_string())?;
    persist_imported_blocks(db, &doc.id, &blocks, &tags).map_err(|e| e.to_string())?;
    Ok(Some(doc))
}

pub fn import_zip_archive(
    db: &Db,
    user_id: &str,
    archive_name: &str,
    bytes: &[u8],
) -> Result<ImportResult, String> {
    let cursor = Cursor::new(bytes);
    let mut archive = ZipArchive::new(cursor).map_err(|e| format!("Invalid zip archive: {e}"))?;

    let mut files: Vec<(String, Vec<u8>)> = Vec::new();
    let mut images: HashMap<String, Vec<u8>> = HashMap::new();
    let mut skipped = 0usize;

    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| e.to_string())?;
        if entry.is_dir() {
            continue;
        }
        let name = entry.name().replace('\\', "/");
        if is_hidden_or_unsafe(&name) {
            continue;
        }
        let ext = Path::new(&name)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();

        if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp") {
            let mut data = Vec::new();
            if entry.read_to_end(&mut data).is_ok() && data.len() <= 10 * 1024 * 1024 {
                images.insert(name, data);
            }
            continue;
        }

        if matches!(ext.as_str(), "md" | "markdown" | "txt" | "html" | "htm") {
            if files.len() >= MAX_IMPORT_DOCS {
                skipped += 1;
                continue;
            }
            let mut data = Vec::new();
            if entry.read_to_end(&mut data).is_ok() && data.len() <= MAX_SINGLE_FILE_BYTES {
                files.push((name, data));
            } else {
                skipped += 1;
            }
        } else {
            skipped += 1;
        }
    }

    if files.is_empty() {
        return Ok(ImportResult {
            root_document_id: None,
            imported_count: 0,
            skipped_count: skipped,
        });
    }

    files.sort_by(|a, b| a.0.cmp(&b.0));

    let root_name = Path::new(archive_name)
        .file_stem()
        .and_then(|s| s.to_str())
        .map(clean_title_from_stem)
        .unwrap_or_else(|| "Imported archive".to_string());
    let root_doc = create_document(db, user_id, Some(&root_name), None).map_err(|e| e.to_string())?;

    let mut folder_docs: HashMap<String, String> = HashMap::new();
    let mut created_docs: Vec<(String, String, Vec<String>, String)> = Vec::new(); // (doc_id, path, tags, raw_body)
    let mut name_to_doc_id: HashMap<String, String> = HashMap::new();

    for (path, data) in &files {
        let parts: Vec<&str> = path.split('/').filter(|p| !p.is_empty()).collect();
        let mut parent_id = root_doc.id.clone();
        let mut folder_acc = String::new();

        for dir in &parts[..parts.len().saturating_sub(1)] {
            if !folder_acc.is_empty() {
                folder_acc.push('/');
            }
            folder_acc.push_str(dir);
            if let Some(existing) = folder_docs.get(&folder_acc) {
                parent_id = existing.clone();
            } else {
                let folder_title = clean_title_from_stem(dir);
                let fdoc = create_document(db, user_id, Some(&folder_title), Some(&parent_id))
                    .map_err(|e| e.to_string())?;
                folder_docs.insert(folder_acc.clone(), fdoc.id.clone());
                parent_id = fdoc.id;
            }
        }

        let filename = parts.last().copied().unwrap_or("Untitled");
        let stem = Path::new(filename)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or("Untitled");
        let raw_text = String::from_utf8_lossy(data).to_string();
        let fm = parse_frontmatter(&raw_text);
        let title = fm.title.unwrap_or_else(|| clean_title_from_stem(stem));

        let doc = create_document(db, user_id, Some(&title), Some(&parent_id))
            .map_err(|e| e.to_string())?;
        name_to_doc_id.insert(title.to_lowercase(), doc.id.clone());
        name_to_doc_id.insert(stem.to_lowercase(), doc.id.clone());
        name_to_doc_id.insert(path.to_lowercase(), doc.id.clone());

        created_docs.push((doc.id, path.clone(), fm.tags, fm.body));
    }

    // Second pass: resolve wiki links (`[[Page]]`) and bundled images, then persist blocks
    let mut imported_count = 0usize;
    for (doc_id, path, tags, body) in created_docs {
        let rewritten = rewrite_wikilinks(&body, &name_to_doc_id);
        let mut blocks = markdown_to_blocks(&rewritten);

        // Upload any referenced archive images
        let dir = Path::new(&path)
            .parent()
            .and_then(|p| p.to_str())
            .unwrap_or("");
        for b in &mut blocks {
            if b.kind == "image"
                && let Some(ref url) = b.url
                && !url.starts_with("http://")
                && !url.starts_with("https://")
                && !url.starts_with("/files/")
            {
                let rel = if dir.is_empty() {
                    url.trim_start_matches("./").to_string()
                } else {
                    format!("{dir}/{}", url.trim_start_matches("./"))
                };
                let img_bytes = images.get(&rel).or_else(|| {
                    let fname = Path::new(url).file_name()?.to_str()?;
                    images
                        .iter()
                        .find(|(k, _)| Path::new(k).file_name().and_then(|n| n.to_str()) == Some(fname))
                        .map(|(_, v)| v)
                });
                if let Some(bytes) = img_bytes
                    && let Ok(stored) = upload_image(db, user_id, Some(&doc_id), bytes)
                {
                    b.url = Some(format!("/files/{}", stored.id));
                }
            }
        }

        if persist_imported_blocks(db, &doc_id, &blocks, &tags).is_ok() {
            imported_count += 1;
        }
    }

    Ok(ImportResult {
        root_document_id: Some(root_doc.id),
        imported_count,
        skipped_count: skipped,
    })
}

fn persist_imported_blocks(
    db: &Db,
    document_id: &str,
    blocks: &[Block],
    tags: &[String],
) -> Result<(), rusqlite::Error> {
    save_initial_blocks(db, document_id, blocks)?;
    let excerpt = blocks_to_excerpt(blocks);
    let plain = blocks_to_plain_text(blocks);
    let now = now_iso();
    save_excerpt_and_auto_title(db, document_id, excerpt.as_deref(), &plain, &now, "Untitled")?;
    for tag in tags {
        let _ = attach_tag_unchecked(db, document_id, tag);
    }
    Ok(())
}

fn rewrite_wikilinks(input: &str, lookup: &HashMap<String, String>) -> String {
    let mut out = String::with_capacity(input.len());
    let mut rest = input;
    while let Some(start) = rest.find("[[") {
        out.push_str(&rest[..start]);
        let after = &rest[start + 2..];
        if let Some(end) = after.find("]]") {
            let inner = &after[..end];
            let (target_raw, display) = match inner.split_once('|') {
                Some((t, d)) => (t.trim(), d.trim()),
                None => (inner.trim(), inner.trim()),
            };
            let target_no_heading = target_raw.split('#').next().unwrap_or(target_raw).trim();
            let key = target_no_heading.to_lowercase();
            let logseq_key = key.replace('/', "___");
            if let Some(doc_id) = lookup.get(&key).or_else(|| lookup.get(&logseq_key)) {
                out.push_str(&format!("[{}](/documents/{doc_id})", html_escape(display)));
            } else {
                out.push_str("[[");
                out.push_str(inner);
                out.push_str("]]");
            }
            rest = &after[end + 2..];
        } else {
            out.push_str("[[");
            rest = after;
        }
    }
    out.push_str(rest);
    out
}

fn is_hidden_or_unsafe(path: &str) -> bool {
    if path.starts_with('/') || path.contains("..") {
        return true;
    }
    path.split('/').any(|seg| {
        seg.starts_with('.') || seg == "__MACOSX"
    })
}
