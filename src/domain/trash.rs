use rusqlite::{OptionalExtension, params};

use crate::{
    db::{Db, now_iso},
    domain::{
        documents::{DocumentSummary, get_document_role},
        files::delete_files_on_disk,
        policy::{Action, Role, can},
        search::remove_from_index,
        tags::delete_unused_tags,
    },
};

pub fn trash_document(db: &Db, user_id: &str, document_id: &str) -> Result<Vec<String>, &'static str> {
    let role = get_document_role(db, user_id, document_id).map_err(|_| "db")?;
    if !can(role, Action::Share) {
        return Err("forbidden");
    }
    let now = now_iso();
    let conn = db.lock();
    let mut stmt = conn
        .prepare(
            "WITH RECURSIVE sub(id) AS (
                 SELECT id FROM documents WHERE id = ?1
                 UNION ALL
                 SELECT c.id FROM documents c JOIN sub ON c.parent_id = sub.id
             )
             SELECT d.id FROM documents d JOIN sub ON sub.id = d.id WHERE d.deleted_at IS NULL",
        )
        .map_err(|_| "db")?;
    let ids: Vec<String> = stmt
        .query_map(params![document_id], |r| r.get(0))
        .map_err(|_| "db")?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "db")?;
    drop(stmt);

    for id in &ids {
        conn.execute(
            "UPDATE documents SET deleted_at = ?1, deleted_by_id = ?2 WHERE id = ?3 AND deleted_at IS NULL",
            params![&now, user_id, id],
        )
        .map_err(|_| "db")?;
    }
    Ok(ids)
}

pub fn list_trash(db: &Db, user_id: &str) -> Result<Vec<DocumentSummary>, rusqlite::Error> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "WITH RECURSIVE owned(id) AS (
             SELECT id FROM documents WHERE owner_id = ?1
             UNION
             SELECT c.id FROM documents c JOIN owned o ON c.parent_id = o.id
         )
         SELECT d.id, d.owner_id, d.parent_id, d.title, d.excerpt, d.position,
                d.public_token, d.deleted_at, d.inserted_at, d.updated_at
         FROM documents d
         JOIN owned o ON o.id = d.id
         LEFT JOIN documents p ON p.id = d.parent_id
         WHERE d.deleted_at IS NOT NULL AND p.deleted_at IS NULL
         ORDER BY d.deleted_at DESC",
    )?;
    let rows = stmt.query_map(params![user_id], |r| {
        Ok(DocumentSummary {
            id: r.get(0)?,
            owner_id: r.get(1)?,
            parent_id: r.get(2)?,
            title: r.get(3)?,
            excerpt: r.get(4)?,
            position: r.get(5)?,
            public_token: None,
            deleted_at: r.get(7)?,
            inserted_at: r.get(8)?,
            updated_at: r.get(9)?,
            role: Role::Owner,
            has_children: false,
            tags: Vec::new(),
        })
    })?;
    rows.collect()
}

fn verify_in_trash(
    conn: &rusqlite::Connection,
    user_id: &str,
    document_id: &str,
) -> Result<Option<String>, rusqlite::Error> {
    conn.query_row(
        "SELECT d.deleted_at
         FROM documents d
         LEFT JOIN documents p ON p.id = d.parent_id
         WHERE d.id = ?1
           AND d.deleted_at IS NOT NULL
           AND p.deleted_at IS NULL
           AND EXISTS (
               WITH RECURSIVE up(id, parent_id, owner_id) AS (
                   SELECT d.id, d.parent_id, d.owner_id
                   UNION ALL
                   SELECT a.id, a.parent_id, a.owner_id
                   FROM documents a JOIN up ON a.id = up.parent_id
               )
               SELECT 1 FROM up WHERE up.owner_id = ?2
           )",
        params![document_id, user_id],
        |r| r.get(0),
    )
    .optional()
}

pub fn restore_document(db: &Db, user_id: &str, document_id: &str) -> Result<bool, rusqlite::Error> {
    let conn = db.lock();
    let Some(deleted_at) = verify_in_trash(&conn, user_id, document_id)? else {
        return Ok(false);
    };

    let mut stmt = conn.prepare(
        "WITH RECURSIVE sub(id) AS (
             SELECT id FROM documents WHERE id = ?1
             UNION ALL
             SELECT c.id FROM documents c JOIN sub ON c.parent_id = sub.id
         )
         SELECT id FROM sub",
    )?;
    let ids: Vec<String> = stmt
        .query_map(params![document_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    for id in &ids {
        conn.execute(
            "UPDATE documents SET deleted_at = NULL, deleted_by_id = NULL
             WHERE id = ?1 AND deleted_at = ?2",
            params![id, &deleted_at],
        )?;
    }
    Ok(true)
}

pub fn purge_document(db: &Db, user_id: &str, document_id: &str) -> Result<bool, rusqlite::Error> {
    let (subtree_ids, file_ids) = {
        let conn = db.lock();
        if verify_in_trash(&conn, user_id, document_id)?.is_none() {
            return Ok(false);
        }
        delete_subtree_locked(&conn, document_id)?
    };
    finalize_purge(db, &subtree_ids, &file_ids);
    Ok(true)
}

pub fn empty_trash(db: &Db, user_id: &str) -> Result<usize, rusqlite::Error> {
    let items = list_trash(db, user_id)?;
    let mut count = 0;
    for doc in items {
        if purge_document(db, user_id, &doc.id)? {
            count += 1;
        }
    }
    Ok(count)
}

/// Automatically deletes an empty, untitled document with no children once everyone leaves it.
pub fn delete_empty_document(db: &Db, document_id: &str) -> Result<bool, rusqlite::Error> {
    let result = {
        let conn = db.lock();
        let row: Option<Option<String>> = conn
            .query_row(
                "SELECT d.title FROM documents d
                 WHERE d.id = ?1
                   AND d.deleted_at IS NULL
                   AND NOT EXISTS (SELECT 1 FROM documents c WHERE c.parent_id = d.id)",
                params![document_id],
                |r| r.get(0),
            )
            .optional()?;

        match row {
            Some(title) if title.as_deref().map(str::trim).unwrap_or("").is_empty() => {
                Some(delete_subtree_locked(&conn, document_id)?)
            }
            _ => None,
        }
    };

    if let Some((subtree_ids, file_ids)) = result {
        finalize_purge(db, &subtree_ids, &file_ids);
        Ok(true)
    } else {
        Ok(false)
    }
}

fn delete_subtree_locked(
    conn: &rusqlite::Connection,
    document_id: &str,
) -> Result<(Vec<String>, Vec<String>), rusqlite::Error> {
    let mut stmt = conn.prepare(
        "WITH RECURSIVE sub(id) AS (
             SELECT id FROM documents WHERE id = ?1
             UNION ALL
             SELECT c.id FROM documents c JOIN sub ON c.parent_id = sub.id
         )
         SELECT id FROM sub",
    )?;
    let subtree_ids: Vec<String> = stmt
        .query_map(params![document_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;
    drop(stmt);

    let mut file_ids = Vec::new();
    for id in &subtree_ids {
        let mut fstmt = conn.prepare("SELECT id FROM files WHERE document_id = ?1")?;
        let frows = fstmt.query_map(params![id], |r| r.get::<_, String>(0))?;
        for f in frows {
            file_ids.push(f?);
        }
    }

    conn.execute("DELETE FROM documents WHERE id = ?1", params![document_id])?;
    delete_unused_tags(conn)?;
    Ok((subtree_ids, file_ids))
}

fn finalize_purge(db: &Db, subtree_ids: &[String], file_ids: &[String]) {
    delete_files_on_disk(db, file_ids);
    for id in subtree_ids {
        let _ = remove_from_index(db, id);
    }
}
