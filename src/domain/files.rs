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
    if raw_bytes.is_empty() || raw_bytes.len() > MAX_FILE_BYTES {
        return Err("too_large");
    }

    if let Some(doc_id) = document_id {
        let role = get_document_role(db, user_id, doc_id).map_err(|_| "db")?;
        if !can(role, Action::Write) {
            return Err("forbidden");
        }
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

pub fn get_readable_file(
    db: &Db,
    user_id: Option<&str>,
    file_id: &str,
) -> Result<Option<(StoredFile, Vec<u8>)>, rusqlite::Error> {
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
        return Ok(None);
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
        return Ok(None);
    }

    let path = db.files_dir().join(&file.id);
    match std::fs::read(&path) {
        Ok(bytes) => Ok(Some((file, bytes))),
        Err(_) => Ok(None),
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
