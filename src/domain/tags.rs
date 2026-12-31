use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
use uuid::Uuid;

use crate::{
    db::{Db, now_iso},
    domain::{
        documents::get_document_role,
        policy::{Action, can},
    },
};

const MAX_TAG_CHARS: usize = 40;
const TAG_COLORS: [&str; 6] = ["lavender", "pink", "yellow", "mint", "sky", "peach"];

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Tag {
    pub id: String,
    pub label: String,
    pub key: String,
    pub color: String,
}

pub fn normalize_label(raw: &str) -> Option<String> {
    let collapsed: String = raw.split_whitespace().collect::<Vec<_>>().join(" ");
    let trimmed: String = collapsed.chars().take(MAX_TAG_CHARS).collect();
    if trimmed.is_empty() {
        None
    } else {
        Some(trimmed)
    }
}

pub fn tag_key(label: &str) -> String {
    label.to_lowercase()
}

pub fn color_for(label: &str) -> &'static str {
    let hash = Sha256::digest(tag_key(label).as_bytes());
    let idx = (hash[0] as usize) % TAG_COLORS.len();
    TAG_COLORS[idx]
}

pub fn list_document_tags(db: &Db, document_id: &str) -> Result<Vec<Tag>, rusqlite::Error> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "SELECT t.id, t.label, t.key, t.color
         FROM tags t
         JOIN documents_tags dt ON dt.tag_id = t.id
         WHERE dt.document_id = ?1
         ORDER BY t.key ASC",
    )?;
    let rows = stmt.query_map(params![document_id], |r| {
        Ok(Tag {
            id: r.get(0)?,
            label: r.get(1)?,
            key: r.get(2)?,
            color: r.get(3)?,
        })
    })?;
    rows.collect()
}

pub fn list_tags_for_documents(
    db: &Db,
    document_ids: &[String],
) -> Result<std::collections::HashMap<String, Vec<Tag>>, rusqlite::Error> {
    let mut map: std::collections::HashMap<String, Vec<Tag>> = std::collections::HashMap::new();
    if document_ids.is_empty() {
        return Ok(map);
    }
    let conn = db.lock();
    let placeholders = vec!["?"; document_ids.len()].join(",");
    let sql = format!(
        "SELECT dt.document_id, t.id, t.label, t.key, t.color
         FROM documents_tags dt
         JOIN tags t ON t.id = dt.tag_id
         WHERE dt.document_id IN ({placeholders})
         ORDER BY t.key ASC"
    );
    let mut stmt = conn.prepare(&sql)?;
    let rows = stmt.query_map(rusqlite::params_from_iter(document_ids.iter()), |r| {
        Ok((
            r.get::<_, String>(0)?,
            Tag {
                id: r.get(1)?,
                label: r.get(2)?,
                key: r.get(3)?,
                color: r.get(4)?,
            },
        ))
    })?;
    for row in rows {
        let (doc_id, tag) = row?;
        map.entry(doc_id).or_default().push(tag);
    }
    Ok(map)
}

pub fn visible_tags(db: &Db, user_id: &str) -> Result<Vec<Tag>, rusqlite::Error> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "WITH RECURSIVE readable(id) AS (
             SELECT d.id FROM documents d
             LEFT JOIN memberships m ON m.document_id = d.id AND m.user_id = ?1
             WHERE d.deleted_at IS NULL AND (d.owner_id = ?1 OR m.user_id IS NOT NULL)
             UNION
             SELECT c.id FROM documents c
             JOIN readable r ON c.parent_id = r.id
             WHERE c.deleted_at IS NULL
         )
         SELECT DISTINCT t.id, t.label, t.key, t.color
         FROM tags t
         JOIN documents_tags dt ON dt.tag_id = t.id
         JOIN readable r ON r.id = dt.document_id
         ORDER BY t.key ASC",
    )?;
    let rows = stmt.query_map(params![user_id], |r| {
        Ok(Tag {
            id: r.get(0)?,
            label: r.get(1)?,
            key: r.get(2)?,
            color: r.get(3)?,
        })
    })?;
    rows.collect()
}

#[cfg(test)]
pub fn search_tags(db: &Db, user_id: &str, query: &str) -> Result<Vec<Tag>, rusqlite::Error> {
    let needle = tag_key(query.trim());
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "WITH RECURSIVE readable(id) AS (
             SELECT d.id FROM documents d
             LEFT JOIN memberships m ON m.document_id = d.id AND m.user_id = ?1
             WHERE d.deleted_at IS NULL AND (d.owner_id = ?1 OR m.user_id IS NOT NULL)
             UNION
             SELECT c.id FROM documents c
             JOIN readable r ON c.parent_id = r.id
             WHERE c.deleted_at IS NULL
         )
         SELECT DISTINCT t.id, t.label, t.key, t.color
         FROM tags t
         JOIN documents_tags dt ON dt.tag_id = t.id
         JOIN readable r ON r.id = dt.document_id
         WHERE instr(t.key, ?2) > 0
         ORDER BY t.key ASC
         LIMIT 8",
    )?;
    let rows = stmt.query_map(params![user_id, &needle], |r| {
        Ok(Tag {
            id: r.get(0)?,
            label: r.get(1)?,
            key: r.get(2)?,
            color: r.get(3)?,
        })
    })?;
    rows.collect()
}

pub fn top_tags(db: &Db, user_id: &str, limit: usize) -> Result<Vec<Tag>, rusqlite::Error> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "WITH RECURSIVE readable(id) AS (
             SELECT d.id FROM documents d
             LEFT JOIN memberships m ON m.document_id = d.id AND m.user_id = ?1
             WHERE d.deleted_at IS NULL AND (d.owner_id = ?1 OR m.user_id IS NOT NULL)
             UNION
             SELECT c.id FROM documents c
             JOIN readable r ON c.parent_id = r.id
             WHERE c.deleted_at IS NULL
         )
         SELECT t.id, t.label, t.key, t.color
         FROM tags t
         JOIN documents_tags dt ON dt.tag_id = t.id
         JOIN readable r ON r.id = dt.document_id
         LEFT JOIN tag_searches ts ON ts.tag_id = t.id AND ts.user_id = ?1
         GROUP BY t.id
         ORDER BY COALESCE(MAX(ts.count), 0) DESC, COUNT(dt.document_id) DESC, t.key ASC
         LIMIT ?2",
    )?;
    let rows = stmt.query_map(params![user_id, limit as i64], |r| {
        Ok(Tag {
            id: r.get(0)?,
            label: r.get(1)?,
            key: r.get(2)?,
            color: r.get(3)?,
        })
    })?;
    rows.collect()
}

pub fn record_tag_search(db: &Db, user_id: &str, tag_id: &str) -> Result<(), rusqlite::Error> {
    let conn = db.lock();
    conn.execute(
        "INSERT INTO tag_searches (user_id, tag_id, count, searched_at)
         VALUES (?1, ?2, 1, ?3)
         ON CONFLICT(user_id, tag_id) DO UPDATE SET count = count + 1, searched_at = ?3",
        params![user_id, tag_id, now_iso()],
    )?;
    Ok(())
}

pub fn add_tag(db: &Db, user_id: &str, document_id: &str, raw_label: &str) -> Result<Option<Tag>, rusqlite::Error> {
    let Some(label) = normalize_label(raw_label) else {
        return Ok(None);
    };
    let role = get_document_role(db, user_id, document_id)?;
    if !can(role, Action::Write) {
        return Ok(None);
    }
    let tag = attach_tag_unchecked(db, document_id, &label)?;
    Ok(Some(tag))
}

pub fn attach_tag_unchecked(
    db: &Db,
    document_id: &str,
    label: &str,
) -> Result<Tag, rusqlite::Error> {
    let key = tag_key(label);
    let color = color_for(label);
    let now = now_iso();
    let conn = db.lock();

    conn.execute(
        "INSERT OR IGNORE INTO tags (id, label, key, color, inserted_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
        params![Uuid::new_v4().to_string(), label, &key, color, &now, &now],
    )?;

    let tag: Tag = conn.query_row(
        "SELECT id, label, key, color FROM tags WHERE key = ?1",
        params![&key],
        |r| {
            Ok(Tag {
                id: r.get(0)?,
                label: r.get(1)?,
                key: r.get(2)?,
                color: r.get(3)?,
            })
        },
    )?;

    conn.execute(
        "INSERT OR IGNORE INTO documents_tags (document_id, tag_id, inserted_at)
         VALUES (?1, ?2, ?3)",
        params![document_id, &tag.id, &now],
    )?;

    Ok(tag)
}

pub fn remove_tag(
    db: &Db,
    user_id: &str,
    document_id: &str,
    tag_id: &str,
) -> Result<bool, rusqlite::Error> {
    let role = get_document_role(db, user_id, document_id)?;
    if !can(role, Action::Write) {
        return Ok(false);
    }
    let conn = db.lock();
    let deleted = conn.execute(
        "DELETE FROM documents_tags WHERE document_id = ?1 AND tag_id = ?2",
        params![document_id, tag_id],
    )?;
    if deleted > 0 {
        conn.execute(
            "DELETE FROM tags WHERE id = ?1
             AND NOT EXISTS (SELECT 1 FROM documents_tags WHERE tag_id = ?1)",
            params![tag_id],
        )?;
    }
    Ok(deleted > 0)
}

pub fn get_tag_by_id(db: &Db, tag_id: &str) -> Result<Option<Tag>, rusqlite::Error> {
    let conn = db.lock();
    conn.query_row(
        "SELECT id, label, key, color FROM tags WHERE id = ?1",
        params![tag_id],
        |r| {
            Ok(Tag {
                id: r.get(0)?,
                label: r.get(1)?,
                key: r.get(2)?,
                color: r.get(3)?,
            })
        },
    )
    .optional()
}

pub fn delete_unused_tags(conn: &rusqlite::Connection) -> Result<(), rusqlite::Error> {
    conn.execute(
        "DELETE FROM tags WHERE NOT EXISTS (SELECT 1 FROM documents_tags WHERE tag_id = tags.id)",
        [],
    )?;
    Ok(())
}
