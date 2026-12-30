use std::collections::HashMap;

use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    db::{Db, now_iso},
    domain::{
        policy::{Action, Role, can},
        search::{index_document, remove_from_index},
        tags::{Tag, list_tags_for_documents},
    },
};

pub const MAX_TITLE_CHARS: usize = 500;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct DocumentSummary {
    pub id: String,
    pub owner_id: String,
    pub parent_id: Option<String>,
    pub title: Option<String>,
    pub excerpt: Option<String>,
    pub position: Option<i64>,
    pub public_token: Option<String>,
    pub deleted_at: Option<String>,
    pub inserted_at: String,
    pub updated_at: String,
    pub role: Role,
    pub has_children: bool,
    pub tags: Vec<Tag>,
}

/// Computes the effective role of `user_id` on `document_id` by walking up ancestors
/// (O(depth) recursive CTE, matching Padocs ADR 0023). Returns None if trashed or inaccessible.
pub fn get_document_role(
    db: &Db,
    user_id: &str,
    document_id: &str,
) -> Result<Option<Role>, rusqlite::Error> {
    let conn = db.lock();
    let rank: Option<i64> = conn
        .query_row(
            "WITH RECURSIVE up(id, parent_id, owner_id, deleted_at) AS (
                 SELECT id, parent_id, owner_id, deleted_at
                 FROM documents
                 WHERE id = ?1 AND deleted_at IS NULL
                 UNION ALL
                 SELECT p.id, p.parent_id, p.owner_id, p.deleted_at
                 FROM documents p
                 JOIN up ON p.id = up.parent_id
                 WHERE p.deleted_at IS NULL
             )
             SELECT MAX(
                 CASE
                     WHEN up.owner_id = ?2 THEN 3
                     WHEN m.role = 'editor' THEN 2
                     WHEN m.role = 'viewer' THEN 1
                     ELSE 0
                 END
             )
             FROM up
             LEFT JOIN memberships m ON m.document_id = up.id AND m.user_id = ?2",
            params![document_id, user_id],
            |r| r.get(0),
        )
        .optional()?
        .flatten();
    Ok(rank.and_then(Role::from_rank))
}

/// Computes effective roles of all users with access to `document_id`.
/// Returns None if the document does not exist or is in the trash.
pub fn access_rights(db: &Db, document_id: &str) -> Result<Option<HashMap<String, Role>>, rusqlite::Error> {
    let conn = db.lock();
    let exists: Option<i64> = conn
        .query_row(
            "SELECT 1 FROM documents WHERE id = ?1 AND deleted_at IS NULL",
            params![document_id],
            |r| r.get(0),
        )
        .optional()?;
    if exists.is_none() {
        return Ok(None);
    }

    let mut stmt = conn.prepare(
        "WITH RECURSIVE up(id, parent_id, owner_id) AS (
             SELECT id, parent_id, owner_id
             FROM documents
             WHERE id = ?1 AND deleted_at IS NULL
             UNION ALL
             SELECT p.id, p.parent_id, p.owner_id
             FROM documents p
             JOIN up ON p.id = up.parent_id
             WHERE p.deleted_at IS NULL
         )
         SELECT user_id, MAX(rank) FROM (
             SELECT owner_id AS user_id, 3 AS rank FROM up
             UNION ALL
             SELECT m.user_id, CASE m.role WHEN 'editor' THEN 2 ELSE 1 END AS rank
             FROM memberships m JOIN up ON m.document_id = up.id
         ) GROUP BY user_id",
    )?;
    let mut map = HashMap::new();
    let rows = stmt.query_map(params![document_id], |r| {
        Ok((r.get::<_, String>(0)?, r.get::<_, i64>(1)?))
    })?;
    for row in rows {
        let (uid, rank) = row?;
        if let Some(role) = Role::from_rank(rank) {
            map.insert(uid, role);
        }
    }
    Ok(Some(map))
}

pub fn get_document(
    db: &Db,
    user_id: &str,
    document_id: &str,
) -> Result<Option<DocumentSummary>, rusqlite::Error> {
    let Some(role) = get_document_role(db, user_id, document_id)? else {
        return Ok(None);
    };
    let mut doc = {
        let conn = db.lock();
        let opt = conn
            .query_row(
                "SELECT d.id, d.owner_id, d.parent_id, d.title, d.excerpt, d.position,
                        d.public_token, d.deleted_at, d.inserted_at, d.updated_at,
                        EXISTS(SELECT 1 FROM documents c WHERE c.parent_id = d.id AND c.deleted_at IS NULL)
                 FROM documents d
                 WHERE d.id = ?1 AND d.deleted_at IS NULL",
                params![document_id],
                |r| {
                    let has_children_int: i64 = r.get(10)?;
                    Ok(DocumentSummary {
                        id: r.get(0)?,
                        owner_id: r.get(1)?,
                        parent_id: r.get(2)?,
                        title: r.get(3)?,
                        excerpt: r.get(4)?,
                        position: r.get(5)?,
                        public_token: if role == Role::Owner { r.get(6)? } else { None },
                        deleted_at: r.get(7)?,
                        inserted_at: r.get(8)?,
                        updated_at: r.get(9)?,
                        role,
                        has_children: has_children_int != 0,
                        tags: Vec::new(),
                    })
                },
            )
            .optional()?;
        match opt {
            Some(d) => d,
            None => return Ok(None),
        }
    };
    let mut tags_map = list_tags_for_documents(db, &[doc.id.clone()])?;
    doc.tags = tags_map.remove(&doc.id).unwrap_or_default();
    Ok(Some(doc))
}

pub fn create_document(
    db: &Db,
    user_id: &str,
    title: Option<&str>,
    parent_id: Option<&str>,
) -> Result<DocumentSummary, rusqlite::Error> {
    let id = Uuid::new_v4().to_string();
    let now = now_iso();
    let clean_title = title
        .map(sanitize_title)
        .filter(|t| !t.is_empty());

    let position: Option<i64> = if let Some(pid) = parent_id {
        let conn = db.lock();
        let max_pos: Option<i64> = conn
            .query_row(
                "SELECT MAX(position) FROM documents WHERE parent_id = ?1",
                params![pid],
                |r| r.get(0),
            )
            .optional()?
            .flatten();
        Some(max_pos.unwrap_or(-1) + 1)
    } else {
        None
    };

    {
        let conn = db.lock();
        conn.execute(
            "INSERT INTO documents (id, owner_id, parent_id, title, position, inserted_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
            params![&id, user_id, parent_id, &clean_title, position, &now, &now],
        )?;
    }

    let _ = index_document(db, &id, clean_title.as_deref().unwrap_or(""), "", &now);

    Ok(DocumentSummary {
        id,
        owner_id: user_id.to_string(),
        parent_id: parent_id.map(str::to_string),
        title: clean_title,
        excerpt: None,
        position,
        public_token: None,
        deleted_at: None,
        inserted_at: now.clone(),
        updated_at: now,
        role: Role::Owner,
        has_children: false,
        tags: Vec::new(),
    })
}

pub fn create_sub_document(
    db: &Db,
    user_id: &str,
    parent_id: &str,
) -> Result<Option<DocumentSummary>, rusqlite::Error> {
    let role = get_document_role(db, user_id, parent_id)?;
    if !can(role, Action::Write) {
        return Ok(None);
    }
    let doc = create_document(db, user_id, None, Some(parent_id))?;
    Ok(Some(doc))
}

pub fn sanitize_title(raw: &str) -> String {
    raw.split(['\r', '\n'])
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .collect::<Vec<_>>()
        .join(" ")
        .chars()
        .take(MAX_TITLE_CHARS)
        .collect()
}

pub fn rename_document(
    db: &Db,
    user_id: &str,
    document_id: &str,
    new_title: &str,
) -> Result<Option<DocumentSummary>, rusqlite::Error> {
    let role = get_document_role(db, user_id, document_id)?;
    if !can(role, Action::Write) {
        return Ok(None);
    }
    let clean = sanitize_title(new_title);
    let title_opt = if clean.is_empty() { None } else { Some(clean.clone()) };
    let now = now_iso();

    let existing_text: String = {
        let conn = db.lock();
        conn.execute(
            "UPDATE documents SET title = ?1, updated_at = ?2 WHERE id = ?3 AND deleted_at IS NULL",
            params![&title_opt, &now, document_id],
        )?;
        conn.query_row(
            "SELECT text FROM search_documents WHERE document_id = ?1",
            params![document_id],
            |r| r.get(0),
        )
        .optional()?
        .unwrap_or_default()
    };

    let _ = index_document(db, document_id, title_opt.as_deref().unwrap_or(""), &existing_text, &now);
    get_document(db, user_id, document_id)
}

pub fn record_visit(db: &Db, user_id: &str, document_id: &str) -> Result<(), rusqlite::Error> {
    let now = now_iso();
    let conn = db.lock();
    conn.execute(
        "INSERT INTO document_visits (user_id, document_id, opened_at)
         VALUES (?1, ?2, ?3)
         ON CONFLICT(user_id, document_id) DO UPDATE SET opened_at = ?3",
        params![user_id, document_id, &now],
    )?;
    conn.execute(
        "UPDATE users SET last_document_id = ?1 WHERE id = ?2",
        params![document_id, user_id],
    )?;
    Ok(())
}

/// Lists documents for `/documents`:
/// scope: "recent" (default), "own", "shared", or filtered by tag_id.
pub fn list_documents(
    db: &Db,
    user_id: &str,
    scope: &str,
    tag_id: Option<&str>,
    limit: usize,
) -> Result<(Vec<DocumentSummary>, bool), rusqlite::Error> {
    let fetch_limit = (limit + 1) as i64;
    let mut docs: Vec<DocumentSummary> = {
        let conn = db.lock();
        let mut sql = String::from(
            "WITH RECURSIVE
             accessible(id, rank) AS (
                 SELECT d.id,
                        CASE
                            WHEN d.owner_id = ?1 THEN 3
                            WHEN m.role = 'editor' THEN 2
                            WHEN m.role = 'viewer' THEN 1
                            ELSE 0
                        END AS rank
                 FROM documents d
                 LEFT JOIN memberships m ON m.document_id = d.id AND m.user_id = ?1
                 WHERE d.deleted_at IS NULL AND (d.owner_id = ?1 OR m.user_id IS NOT NULL)
                 UNION ALL
                 SELECT c.id,
                        MAX(a.rank,
                            CASE
                                WHEN c.owner_id = ?1 THEN 3
                                WHEN m.role = 'editor' THEN 2
                                WHEN m.role = 'viewer' THEN 1
                                ELSE 0
                            END)
                 FROM documents c
                 JOIN accessible a ON c.parent_id = a.id
                 LEFT JOIN memberships m ON m.document_id = c.id AND m.user_id = ?1
                 WHERE c.deleted_at IS NULL
             ),
             best_roles(id, rank) AS (
                 SELECT id, MAX(rank) FROM accessible GROUP BY id
             )
             SELECT d.id, d.owner_id, d.parent_id, d.title, d.excerpt, d.position,
                    d.public_token, d.deleted_at, d.inserted_at, d.updated_at, br.rank,
                    EXISTS(SELECT 1 FROM documents c WHERE c.parent_id = d.id AND c.deleted_at IS NULL)
             FROM documents d
             JOIN best_roles br ON br.id = d.id
             LEFT JOIN document_visits v ON v.document_id = d.id AND v.user_id = ?1
             WHERE d.deleted_at IS NULL",
        );

        let mut bind_params: Vec<rusqlite::types::Value> = vec![user_id.to_string().into()];

        if let Some(tid) = tag_id {
            bind_params.push(tid.to_string().into());
            let idx = bind_params.len();
            sql.push_str(&format!(
                " AND EXISTS (SELECT 1 FROM documents_tags dt WHERE dt.document_id = d.id AND dt.tag_id = ?{idx})"
            ));
        }

        match scope {
            "own" => sql.push_str(" AND d.owner_id = ?1 ORDER BY d.updated_at DESC"),
            "shared" => sql.push_str(" AND d.owner_id != ?1 ORDER BY d.updated_at DESC"),
            _ => sql.push_str(" ORDER BY COALESCE(v.opened_at, d.updated_at) DESC"),
        }

        bind_params.push(fetch_limit.into());
        let lim_idx = bind_params.len();
        sql.push_str(&format!(" LIMIT ?{lim_idx}"));

        let mut stmt = conn.prepare(&sql)?;
        let rows = stmt.query_map(rusqlite::params_from_iter(bind_params), |r| {
            let rank: i64 = r.get(10)?;
            let role = Role::from_rank(rank).unwrap_or(Role::Viewer);
            let has_children_int: i64 = r.get(11)?;
            Ok(DocumentSummary {
                id: r.get(0)?,
                owner_id: r.get(1)?,
                parent_id: r.get(2)?,
                title: r.get(3)?,
                excerpt: r.get(4)?,
                position: r.get(5)?,
                public_token: if role == Role::Owner { r.get(6)? } else { None },
                deleted_at: r.get(7)?,
                inserted_at: r.get(8)?,
                updated_at: r.get(9)?,
                role,
                has_children: has_children_int != 0,
                tags: Vec::new(),
            })
        })?;
        rows.collect::<Result<Vec<_>, _>>()?
    };

    let has_more = docs.len() > limit;
    docs.truncate(limit);

    let ids: Vec<String> = docs.iter().map(|d| d.id.clone()).collect();
    let mut tags_map = list_tags_for_documents(db, &ids)?;
    for doc in &mut docs {
        doc.tags = tags_map.remove(&doc.id).unwrap_or_default();
    }

    Ok((docs, has_more))
}

pub fn save_excerpt_and_auto_title(
    db: &Db,
    document_id: &str,
    excerpt: Option<&str>,
    plain_text: &str,
    at: &str,
    dated_title: &str,
) -> Result<Option<(Option<String>, String)>, rusqlite::Error> {
    let updated: Option<(Option<String>, String)> = {
        let conn = db.lock();
        let rows = conn.execute(
            "UPDATE documents
             SET excerpt = ?1,
                 updated_at = ?2,
                 title = CASE
                     WHEN COALESCE(TRIM(title), '') = '' AND ?1 IS NOT NULL THEN ?3
                     ELSE title
                 END
             WHERE id = ?4 AND deleted_at IS NULL",
            params![excerpt, at, dated_title, document_id],
        )?;
        if rows == 0 {
            None
        } else {
            conn.query_row(
                "SELECT title, updated_at FROM documents WHERE id = ?1",
                params![document_id],
                |r| Ok((r.get(0)?, r.get(1)?)),
            )
            .optional()?
        }
    };

    if let Some((ref title, ref updated_at)) = updated {
        let _ = index_document(
            db,
            document_id,
            title.as_deref().unwrap_or(""),
            plain_text,
            updated_at,
        );
    } else {
        let _ = remove_from_index(db, document_id);
    }

    Ok(updated)
}
