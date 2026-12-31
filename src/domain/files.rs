use std::io::Cursor;

use image::ImageFormat;
use rusqlite::{OptionalExtension, params};
use uuid::Uuid;

use crate::{
    db::{Db, now_iso},
    domain::{
        documents::get_document_role,
        policy::{Action, can},
    },
};

pub const MAX_FILE_BYTES: usize = 10 * 1024 * 1024;

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct StoredFile {
    pub id: String,
    pub document_id: Option<String>,
    pub owner_id: String,
    pub content_type: String,
    pub size: i64,
}

/// Validates magic bytes, strips EXIF/camera metadata by re-encoding, and stores on disk.
pub fn upload_image(
    db: &Db,
    user_id: &str,
    document_id: Option<&str>,
    raw_bytes: &[u8],
) -> Result<StoredFile, &'static str> {
    if let Some(doc_id) = document_id {
        let role = get_document_role(db, user_id, doc_id).map_err(|_| "db")?;
        if !can(role, Action::Write) {
            return Err("forbidden");
        }
    }

    if raw_bytes.len() > MAX_FILE_BYTES {
        return Err("too_large");
    }
    if raw_bytes.is_empty() {
        return Err("unsupported_type");
    }

    let format = image::guess_format(raw_bytes).map_err(|_| "unsupported_type")?;
    let (content_type, cleaned_bytes) = match format {
        ImageFormat::Png => {
            let img = image::load_from_memory_with_format(raw_bytes, ImageFormat::Png)
                .map_err(|_| "unsupported_type")?;
            let mut out = Cursor::new(Vec::new());
            img.write_to(&mut out, ImageFormat::Png)
                .map_err(|_| "storage")?;
            ("image/png", out.into_inner())
        }
        ImageFormat::Jpeg => {
            let img = image::load_from_memory_with_format(raw_bytes, ImageFormat::Jpeg)
                .map_err(|_| "unsupported_type")?;
            let mut out = Cursor::new(Vec::new());
            img.write_to(&mut out, ImageFormat::Jpeg)
                .map_err(|_| "storage")?;
            ("image/jpeg", out.into_inner())
        }
        ImageFormat::WebP => {
            let img = image::load_from_memory_with_format(raw_bytes, ImageFormat::WebP)
                .map_err(|_| "unsupported_type")?;
            let mut out = Cursor::new(Vec::new());
            img.write_to(&mut out, ImageFormat::WebP)
                .map_err(|_| "storage")?;
            ("image/webp", out.into_inner())
        }
        ImageFormat::Gif => ("image/gif", raw_bytes.to_vec()),
        _ => return Err("unsupported_type"),
    };

    let id = Uuid::new_v4().to_string();
    let path = db.files_dir().join(&id);
    std::fs::write(&path, &cleaned_bytes).map_err(|_| "storage")?;

    let size = cleaned_bytes.len() as i64;
    let conn = db.lock();
    conn.execute(
        "INSERT INTO files (id, document_id, owner_id, content_type, size, inserted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![&id, document_id, user_id, content_type, size, now_iso()],
    )
    .map_err(|_| "db")?;

    Ok(StoredFile {
        id,
        document_id: document_id.map(str::to_string),
        owner_id: user_id.to_string(),
        content_type: content_type.to_string(),
        size,
    })
}

pub enum FileLookup {
    Found(StoredFile, Vec<u8>),
    MissingOnDisk,
    NotFound,
}

pub fn lookup_readable_file(
    db: &Db,
    user_id: Option<&str>,
    file_id: &str,
) -> Result<FileLookup, rusqlite::Error> {
    let file: Option<StoredFile> = {
        let conn = db.lock();
        conn.query_row(
            "SELECT id, document_id, owner_id, content_type, size FROM files WHERE id = ?1",
            params![file_id],
            |r| {
                Ok(StoredFile {
                    id: r.get(0)?,
                    document_id: r.get(1)?,
                    owner_id: r.get(2)?,
                    content_type: r.get(3)?,
                    size: r.get(4)?,
                })
            },
        )
        .optional()?
    };

    let Some(file) = file else {
        return Ok(FileLookup::NotFound);
    };

    let allowed = match (&file.document_id, user_id) {
        (Some(doc_id), Some(uid)) => {
            if can(get_document_role(db, uid, doc_id)?, Action::Read) {
                true
            } else {
                is_document_public(db, doc_id)?
            }
        }
        (Some(doc_id), None) => is_document_public(db, doc_id)?,
        (None, Some(uid)) => file.owner_id == uid,
        (None, None) => false,
    };

    if !allowed {
        return Ok(FileLookup::NotFound);
    }

    let path = db.files_dir().join(&file.id);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(FileLookup::Found(file, bytes)),
        Err(_) => Ok(FileLookup::MissingOnDisk),
    }
}

#[allow(dead_code)]
pub fn get_readable_file(
    db: &Db,
    user_id: Option<&str>,
    file_id: &str,
) -> Result<Option<(StoredFile, Vec<u8>)>, rusqlite::Error> {
    match lookup_readable_file(db, user_id, file_id)? {
        FileLookup::Found(file, bytes) => Ok(Some((file, bytes))),
        FileLookup::MissingOnDisk | FileLookup::NotFound => Ok(None),
    }
}

fn is_document_public(db: &Db, doc_id: &str) -> Result<bool, rusqlite::Error> {
    let conn = db.lock();
    let found: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM documents WHERE id = ?1 AND public_token IS NOT NULL AND deleted_at IS NULL",
            params![doc_id],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub fn delete_files_on_disk(db: &Db, file_ids: &[String]) {
    let dir = db.files_dir();
    for id in file_ids {
        let _ = std::fs::remove_file(dir.join(id));
    }
}

/// Scans all historical updates and snapshots of every document to find referenced `/files/<uuid>`
/// ids, then deletes files attached to `document_id` that are no longer referenced anywhere.
#[allow(dead_code)]
pub fn delete_unused_for_document(db: &Db, document_id: &str) -> Result<usize, rusqlite::Error> {
    let candidates: Vec<String> = {
        let conn = db.lock();
        let mut stmt = conn.prepare("SELECT id FROM files WHERE document_id = ?1")?;
        let rows = stmt.query_map(params![document_id], |r| r.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };
    if candidates.is_empty() {
        return Ok(0);
    }

    let referenced = collect_referenced_file_ids(db)?;
    let unused: Vec<String> = candidates
        .into_iter()
        .filter(|id| !referenced.contains(id))
        .collect();
    if unused.is_empty() {
        return Ok(0);
    }

    {
        let conn = db.lock();
        for id in &unused {
            conn.execute("DELETE FROM files WHERE id = ?1", params![id])?;
        }
    }
    delete_files_on_disk(db, &unused);
    Ok(unused.len())
}

/// Checks documents untouched since `before_iso` that have not been checked since their last edit,
/// deleting their unreferenced files and stamping `files_checked_at`.
#[allow(dead_code)]
pub fn delete_unused_files(db: &Db, before_iso: &str) -> Result<usize, rusqlite::Error> {
    let doc_ids: Vec<String> = {
        let conn = db.lock();
        let mut stmt = conn.prepare(
            "SELECT id FROM documents
             WHERE updated_at < ?1
               AND (files_checked_at IS NULL OR files_checked_at < updated_at)",
        )?;
        let rows = stmt.query_map(params![before_iso], |r| r.get::<_, String>(0))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let mut total = 0usize;
    let now = now_iso();
    for doc_id in doc_ids {
        total += delete_unused_for_document(db, &doc_id)?;
        let conn = db.lock();
        conn.execute(
            "UPDATE documents SET files_checked_at = ?1 WHERE id = ?2",
            params![&now, &doc_id],
        )?;
    }
    Ok(total)
}

#[allow(dead_code)]
fn collect_referenced_file_ids(db: &Db) -> Result<std::collections::HashSet<String>, rusqlite::Error> {
    use std::collections::HashSet;
    use yrs::{Any, Doc, Out, ReadTxn, Transact, Update, Xml, XmlElementRef, XmlFragment, XmlOut, updates::decoder::Decode};

    fn extract_urls_from_str(s: &str, out: &mut HashSet<String>) {
        let mut rest = s;
        while let Some(idx) = rest.find("/files/") {
            let after = &rest[idx + 7..];
            let id: String = after
                .chars()
                .take_while(|c| c.is_ascii_hexdigit() || *c == '-')
                .collect();
            if id.len() == 36 {
                out.insert(id);
            }
            rest = after;
        }
    }

    fn walk_element<T: ReadTxn>(txn: &T, el: &XmlElementRef, out: &mut HashSet<String>) {
        for (_, v) in el.attributes(txn) {
            if let Out::Any(Any::String(s)) = v {
                extract_urls_from_str(&s, out);
            }
        }
        for child in el.children(txn) {
            match child {
                XmlOut::Element(sub) => walk_element(txn, &sub, out),
                XmlOut::Text(txt) => {
                    let plain = yrs::GetString::get_string(&txt, txn);
                    extract_urls_from_str(&plain, out);
                }
                XmlOut::Fragment(_) => {}
            }
        }
    }

    fn collect_from_doc(doc: &Doc, out: &mut HashSet<String>) {
        let frag = doc.get_or_insert_xml_fragment(crate::domain::content::FRAGMENT_NAME);
        let txn = doc.transact();
        for child in frag.children(&txn) {
            match child {
                XmlOut::Element(el) => walk_element(&txn, &el, out),
                XmlOut::Text(txt) => {
                    let plain = yrs::GetString::get_string(&txt, &txn);
                    extract_urls_from_str(&plain, out);
                }
                XmlOut::Fragment(_) => {}
            }
        }
    }

    let doc_rows: Vec<(String, Option<Vec<u8>>)> = {
        let conn = db.lock();
        let mut stmt = conn.prepare("SELECT id, snapshot FROM documents")?;
        let rows = stmt.query_map([], |r| Ok((r.get(0)?, r.get(1)?)))?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let mut referenced = HashSet::new();
    for (doc_id, snapshot) in doc_rows {
        let updates: Vec<Vec<u8>> = {
            let conn = db.lock();
            let mut stmt = conn.prepare(
                "SELECT data FROM document_updates WHERE document_id = ?1 ORDER BY id ASC",
            )?;
            let rows = stmt.query_map(params![&doc_id], |r| r.get::<_, Vec<u8>>(0))?;
            rows.collect::<Result<Vec<_>, _>>()?
        };

        if updates.is_empty() {
            if let Some(snap) = snapshot {
                let doc = Doc::new();
                if let Ok(u) = Update::decode_v1(&snap) {
                    let _ = doc.transact_mut().apply_update(u);
                }
                collect_from_doc(&doc, &mut referenced);
            }
            continue;
        }

        // Replay each historical update incrementally so files shown in any kept version stay protected
        let doc = Doc::new();
        for raw in &updates {
            if let Ok(u) = Update::decode_v1(raw) {
                let _ = doc.transact_mut().apply_update(u);
                collect_from_doc(&doc, &mut referenced);
            }
        }
    }

    Ok(referenced)
}

#[cfg(test)]
pub fn list_ids(db: &Db, doc_ids: &[&str]) -> Result<Vec<String>, rusqlite::Error> {
    let conn = db.lock();
    let mut out = Vec::new();
    for id in doc_ids {
        let mut stmt = conn.prepare("SELECT id FROM files WHERE document_id = ?1")?;
        let rows = stmt.query_map(params![id], |r| r.get::<_, String>(0))?;
        for r in rows {
            out.push(r?);
        }
    }
    Ok(out)
}
