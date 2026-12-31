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

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SkipReason {
    Unsafe,
    Unsupported,
    TooMany,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SkippedEntry {
    pub path: String,
    pub reason: SkipReason,
}

#[allow(dead_code)]
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PlannedDoc {
    pub key: String,
    pub title: String,
    pub parent: Option<String>,
    pub path: Option<String>,
    pub format: Option<String>,
}

#[allow(dead_code)]
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct ArchivePlan {
    pub documents: Vec<PlannedDoc>,
    pub attachments: Vec<String>,
    pub skipped: Vec<SkippedEntry>,
}

#[allow(dead_code)]
pub fn parse_frontmatter_meta(raw: Option<&str>) -> (Option<String>, Vec<String>) {
    let Some(raw) = raw else {
        return (None, Vec::new());
    };
    let fm = parse_frontmatter_raw(raw);
    (fm.title, fm.tags)
}

#[derive(Debug, Default)]
struct FrontMatter {
    title: Option<String>,
    tags: Vec<String>,
    body: String,
}

fn parse_frontmatter_raw(raw: &str) -> FrontMatter {
    let mut fm = parse_frontmatter(raw);
    if fm.title.is_none() && fm.tags.is_empty() && !raw.trim_start().starts_with("---") {
        // Also accept bare YAML-style frontmatter snippet (as tested by Archive.front_matter/1)
        parse_yaml_subset(raw, &mut fm);
    }
    fm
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

    // Check Logseq properties at top of file (including `- title:: ...` inside first bullet block)
    let mut lines = trimmed.lines().peekable();
    let mut consumed = false;
    while let Some(&line) = lines.peek() {
        let stripped = line.trim_start().strip_prefix("- ").unwrap_or(line.trim_start());
        if let Some((k, v)) = stripped.split_once("::") {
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
    let trimmed = raw.trim();
    // Handle space-separated Logseq wiki-tags like `[[un]] [[deux]]` when no commas are present
    if !trimmed.contains(',') && trimmed.contains("[[") && trimmed.contains("]]") {
        let mut out = Vec::new();
        let mut rest = trimmed;
        while let Some(start) = rest.find("[[") {
            let after = &rest[start + 2..];
            if let Some(end) = after.find("]]") {
                if let Some(lbl) = normalize_label(&after[..end]) {
                    out.push(lbl);
                }
                rest = &after[end + 2..];
            } else {
                break;
            }
        }
        return out;
    }

    let inner = trimmed.trim_start_matches('[').trim_end_matches(']');
    inner
        .split(',')
        .filter_map(|part| {
            let cleaned = part
                .trim()
                .trim_matches('"')
                .trim_matches('\'')
                .trim_start_matches('#')
                .trim_start_matches("[[")
                .trim_end_matches("]]")
                .trim_start_matches('#');
            normalize_label(cleaned)
        })
        .collect()
}

/// Plans how archive entries map to a tree of Padocs documents (matching `Padocs.Document.Archive.plan/3`).
#[allow(dead_code)]
pub fn plan_archive(paths: &[&str], archive_name: &str, max_documents: usize) -> ArchivePlan {
    use std::collections::BTreeMap;

    let mut attachments = Vec::new();
    let mut skipped = Vec::new();
    let mut doc_entries: Vec<(Vec<String>, String, String, String)> = Vec::new(); // (folder_segments, stem, original_path, format)

    for &orig in paths {
        let norm = orig.replace('\\', "/");
        if norm.ends_with('/') {
            continue;
        }
        if is_unsafe_path(&norm) {
            skipped.push(SkippedEntry {
                path: orig.to_string(),
                reason: SkipReason::Unsafe,
            });
            continue;
        }
        if is_hidden_or_system(&norm) {
            continue;
        }

        let ext = Path::new(&norm)
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_lowercase();
        if matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "webp") {
            attachments.push(orig.to_string());
            continue;
        }
        let format = match ext.as_str() {
            "md" | "markdown" | "txt" => "markdown",
            "html" | "htm" => "html",
            "docx" => "docx",
            _ => {
                skipped.push(SkippedEntry {
                    path: orig.to_string(),
                    reason: SkipReason::Unsupported,
                });
                continue;
            }
        };

        let parts: Vec<String> = norm
            .split('/')
            .filter(|s| !s.is_empty())
            .map(str::to_string)
            .collect();
        let Some((last, dirs)) = parts.split_last() else {
            continue;
        };
        let stem = Path::new(last)
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or(last)
            .to_string();
        doc_entries.push((dirs.to_vec(), stem, orig.to_string(), format.to_string()));
    }

    if doc_entries.is_empty() {
        return ArchivePlan {
            documents: Vec::new(),
            attachments,
            skipped,
        };
    }

    // Determine whether all document entries share a single top-level folder
    let single_top: Option<String> = {
        let first_dir = doc_entries[0].0.first().cloned();
        if let Some(ref top) = first_dir
            && doc_entries.iter().all(|(dirs, _, _, _)| dirs.first() == Some(top))
        {
            Some(top.clone())
        } else {
            None
        }
    };

    let root_title = if let Some(ref top) = single_top {
        clean_title_from_stem(top)
    } else {
        Path::new(archive_name)
            .file_stem()
            .and_then(|s| s.to_str())
            .map(clean_title_from_stem)
            .unwrap_or_else(|| "Archive".to_string())
    };

    // Build tree nodes keyed by normalized path (with Notion folder+file merging on identical key)
    struct Node {
        key: String,
        title: String,
        parent: Option<String>,
        path: Option<String>,
        format: Option<String>,
    }

    let mut nodes: BTreeMap<String, Node> = BTreeMap::new();
    let root_key = "__root__".to_string();
    nodes.insert(
        root_key.clone(),
        Node {
            key: root_key.clone(),
            title: root_title,
            parent: None,
            path: None,
            format: None,
        },
    );

    for (dirs, stem, orig_path, format) in doc_entries {
        let rel_dirs = if single_top.is_some() { &dirs[1..] } else { &dirs[..] };
        let mut parent_key = root_key.clone();
        let mut acc = String::new();
        for d in rel_dirs {
            if !acc.is_empty() {
                acc.push('/');
            }
            acc.push_str(d);
            if !nodes.contains_key(&acc) {
                nodes.insert(
                    acc.clone(),
                    Node {
                        key: acc.clone(),
                        title: clean_title_from_stem(d),
                        parent: Some(parent_key.clone()),
                        path: None,
                        format: None,
                    },
                );
            }
            parent_key = acc.clone();
        }

        let file_key = if acc.is_empty() {
            stem.clone()
        } else {
            format!("{acc}/{stem}")
        };
        if let Some(existing) = nodes.get_mut(&file_key) {
            // Merge Notion file + folder of same name into one document
            existing.path = Some(orig_path);
            existing.format = Some(format);
        } else {
            nodes.insert(
                file_key.clone(),
                Node {
                    key: file_key,
                    title: clean_title_from_stem(&stem),
                    parent: Some(parent_key),
                    path: Some(orig_path),
                    format: Some(format),
                },
            );
        }
    }

    // Traverse pre-order with siblings sorted case-insensitively by title
    fn collect_order(
        parent_key: &str,
        nodes: &BTreeMap<String, Node>,
        out: &mut Vec<PlannedDoc>,
    ) {
        let mut children: Vec<&Node> = nodes
            .values()
            .filter(|n| n.parent.as_deref() == Some(parent_key))
            .collect();
        children.sort_by(|a, b| {
            a.title
                .to_lowercase()
                .cmp(&b.title.to_lowercase())
                .then_with(|| a.key.cmp(&b.key))
        });
        for ch in children {
            out.push(PlannedDoc {
                key: ch.key.clone(),
                title: ch.title.clone(),
                parent: ch.parent.clone(),
                path: ch.path.clone(),
                format: ch.format.clone(),
            });
            collect_order(&ch.key, nodes, out);
        }
    }

    let root = &nodes[&root_key];
    let mut ordered = vec![PlannedDoc {
        key: root.key.clone(),
        title: root.title.clone(),
        parent: None,
        path: None,
        format: None,
    }];
    collect_order(&root_key, &nodes, &mut ordered);

    if ordered.len() > max_documents {
        let overflow = ordered.split_off(max_documents);
        for dropped in overflow {
            skipped.push(SkippedEntry {
                path: dropped.path.unwrap_or(dropped.key),
                reason: SkipReason::TooMany,
            });
        }
    }

    ArchivePlan {
        documents: ordered,
        attachments,
        skipped,
    }
}

/// Imports a document directly from a raw Yjs binary state (matching `Document.import_document/5`).
#[allow(dead_code)]
pub fn import_yjs_document(
    db: &Db,
    user_id: &str,
    title: &str,
    state_bytes: &[u8],
    parent_id: Option<&str>,
    tags: &[&str],
) -> Result<DocumentSummary, &'static str> {
    use yrs::{Doc, Transact, Update, updates::decoder::Decode};

    const MAX_YJS_BYTES: usize = 5_000_000;
    const MAX_TITLE_CHARS: usize = 500;

    if state_bytes.len() > MAX_YJS_BYTES {
        return Err("content too large");
    }

    let doc = Doc::new();
    let update = Update::decode_v1(state_bytes).map_err(|_| "unreadable content")?;
    doc.transact_mut()
        .apply_update(update)
        .map_err(|_| "unreadable content")?;

    if let Some(pid) = parent_id {
        let role = crate::domain::documents::get_document_role(db, user_id, pid).map_err(|_| "db")?;
        if !crate::domain::policy::can(role, crate::domain::policy::Action::Write) {
            return Err("forbidden");
        }
    }

    let truncated_title: String = title.chars().take(MAX_TITLE_CHARS).collect();
    let created = create_document(db, user_id, Some(&truncated_title), parent_id).map_err(|_| "db")?;

    let blocks = crate::domain::content::read_blocks(&doc);
    let excerpt = blocks_to_excerpt(&blocks);
    let plain = blocks_to_plain_text(&blocks);
    let now = now_iso();
    crate::domain::history::append_update(db, &created.id, state_bytes, &now, &now)
        .map_err(|_| "db")?;
    save_excerpt_and_auto_title(db, &created.id, excerpt.as_deref(), &plain, &now, "Untitled")
        .map_err(|_| "db")?;

    for tag in tags {
        if let Some(clean) = normalize_label(tag) {
            let _ = attach_tag_unchecked(db, &created.id, &clean);
        }
    }

    crate::domain::documents::get_document(db, user_id, &created.id)
        .map_err(|_| "db")?
        .ok_or("db")
}

fn is_unsafe_path(path: &str) -> bool {
    path.starts_with('/') || path.split('/').any(|seg| seg == "..")
}

fn is_hidden_or_system(path: &str) -> bool {
    path.split('/').any(|seg| {
        seg.starts_with('.')
            || seg == "__MACOSX"
            || seg.eq_ignore_ascii_case("Thumbs.db")
            || seg.eq_ignore_ascii_case("desktop.ini")
    })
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
