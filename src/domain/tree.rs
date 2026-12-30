use std::collections::{HashMap, HashSet};

use rusqlite::{OptionalExtension, params};

use crate::{
    db::Db,
    domain::{
        documents::{DocumentSummary, get_document, get_document_role},
        policy::{Action, Role, can},
    },
};

#[derive(Debug, Clone)]
pub struct TreeNode {
    pub doc: DocumentSummary,
    pub depth: usize,
}

/// Ancestors of `document` that `user_id` can read, ordered root -> parent.
pub fn list_ancestors(
    db: &Db,
    user_id: &str,
    document: &DocumentSummary,
) -> Result<Vec<DocumentSummary>, rusqlite::Error> {
    let Some(ref parent_id) = document.parent_id else {
        return Ok(Vec::new());
    };
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "WITH RECURSIVE anc(id, parent_id, depth) AS (
             SELECT id, parent_id, 0 FROM documents WHERE id = ?1
             UNION ALL
             SELECT p.id, p.parent_id, anc.depth + 1
             FROM documents p JOIN anc ON p.id = anc.parent_id
         )
         SELECT d.id, d.owner_id, d.parent_id, d.title, d.excerpt, d.position,
                d.public_token, d.deleted_at, d.inserted_at, d.updated_at, m.role
         FROM anc
         JOIN documents d ON d.id = anc.id
         LEFT JOIN memberships m ON m.document_id = d.id AND m.user_id = ?2
         ORDER BY anc.depth DESC",
    )?;

    let raw: Vec<(DocumentSummary, Option<String>)> = stmt
        .query_map(params![parent_id, user_id], |r| {
            Ok((
                DocumentSummary {
                    id: r.get(0)?,
                    owner_id: r.get(1)?,
                    parent_id: r.get(2)?,
                    title: r.get(3)?,
                    excerpt: r.get(4)?,
                    position: r.get(5)?,
                    public_token: r.get(6)?,
                    deleted_at: r.get(7)?,
                    inserted_at: r.get(8)?,
                    updated_at: r.get(9)?,
                    role: Role::Viewer,
                    has_children: true,
                    tags: Vec::new(),
                },
                r.get::<_, Option<String>>(10)?,
            ))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let mut result = Vec::new();
    let mut parent_rank: i64 = 0;
    for (mut doc, member_role) in raw {
        let own_rank = if doc.owner_id == user_id { 3 } else { 0 };
        let mem_rank = member_role
            .as_deref()
            .and_then(Role::from_str)
            .map(|r| r as i64)
            .unwrap_or(0);
        let rank = parent_rank.max(own_rank).max(mem_rank);
        parent_rank = rank;
        if rank > 0 && doc.deleted_at.is_none() {
            doc.role = Role::from_rank(rank).unwrap_or(Role::Viewer);
            result.push(doc);
        }
    }
    Ok(result)
}

/// Lists immediate sub-documents of `parent_id` readable by `user_id`, sorted by position.
pub fn list_children(
    db: &Db,
    user_id: &str,
    parent_id: &str,
    parent_role: Role,
) -> Result<Vec<DocumentSummary>, rusqlite::Error> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "SELECT d.id, d.owner_id, d.parent_id, d.title, d.excerpt, d.position,
                d.public_token, d.deleted_at, d.inserted_at, d.updated_at, m.role,
                EXISTS(SELECT 1 FROM documents c WHERE c.parent_id = d.id AND c.deleted_at IS NULL)
         FROM documents d
         LEFT JOIN memberships m ON m.document_id = d.id AND m.user_id = ?2
         WHERE d.parent_id = ?1 AND d.deleted_at IS NULL
         ORDER BY COALESCE(d.position, 2147483647) ASC, d.inserted_at ASC, d.id ASC",
    )?;

    let rows = stmt.query_map(params![parent_id, user_id], |r| {
        let owner_id: String = r.get(1)?;
        let member_role: Option<String> = r.get(10)?;
        let own_rank = if owner_id == user_id { 3 } else { 0 };
        let mem_rank = member_role
            .as_deref()
            .and_then(Role::from_str)
            .map(|role| role as i64)
            .unwrap_or(0);
        let eff_rank = (parent_role as i64).max(own_rank).max(mem_rank);
        let role = Role::from_rank(eff_rank).unwrap_or(Role::Viewer);
        let has_children_int: i64 = r.get(11)?;
        Ok(DocumentSummary {
            id: r.get(0)?,
            owner_id,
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
    rows.collect()
}

/// Returns the entire readable subtree starting from `root_id` in pre-order depth traversal.
pub fn list_subtree(
    db: &Db,
    user_id: &str,
    root_id: &str,
) -> Result<Vec<TreeNode>, rusqlite::Error> {
    let Some(root) = get_document(db, user_id, root_id)? else {
        return Ok(Vec::new());
    };
    let mut out = Vec::new();
    walk_tree(db, user_id, root, 0, &mut out)?;
    Ok(out)
}

fn walk_tree(
    db: &Db,
    user_id: &str,
    doc: DocumentSummary,
    depth: usize,
    out: &mut Vec<TreeNode>,
) -> Result<(), rusqlite::Error> {
    let id = doc.id.clone();
    let role = doc.role;
    let has_children = doc.has_children;
    out.push(TreeNode { doc, depth });
    if has_children && depth < 16 {
        let children = list_children(db, user_id, &id, role)?;
        for child in children {
            walk_tree(db, user_id, child, depth + 1, out)?;
        }
    }
    Ok(())
}

/// List valid destinations for the "Move to..." modal: documents `user_id` can write
/// excluding `document_id` itself, its current parent, and all its descendants.
pub fn move_destinations(
    db: &Db,
    user_id: &str,
    document: &DocumentSummary,
) -> Result<Vec<(DocumentSummary, Vec<String>)>, rusqlite::Error> {
    let excluded: HashSet<String> = {
        let conn = db.lock();
        let mut stmt = conn.prepare(
            "WITH RECURSIVE sub(id) AS (
                 SELECT id FROM documents WHERE id = ?1
                 UNION ALL
                 SELECT c.id FROM documents c JOIN sub ON c.parent_id = sub.id
             )
             SELECT id FROM sub",
        )?;
        stmt.query_map(params![&document.id], |r| r.get::<_, String>(0))?
            .collect::<Result<HashSet<_>, _>>()?
    };

    let (all_docs, _) = crate::domain::documents::list_documents(db, user_id, "recent", None, 200)?;
    let by_id: HashMap<String, DocumentSummary> =
        all_docs.iter().cloned().map(|d| (d.id.clone(), d)).collect();

    let mut dests = Vec::new();
    for doc in all_docs {
        if !doc.role.can(Action::Write) {
            continue;
        }
        if excluded.contains(&doc.id) {
            continue;
        }
        if document.parent_id.as_deref() == Some(doc.id.as_str()) {
            continue;
        }
        let mut path = Vec::new();
        let mut cur = doc.parent_id.as_deref();
        let mut guard = 0;
        while let Some(pid) = cur {
            if guard > 12 {
                break;
            }
            guard += 1;
            if let Some(p) = by_id.get(pid) {
                path.push(p.title.clone().unwrap_or_else(|| "Untitled".to_string()));
                cur = p.parent_id.as_deref();
            } else {
                break;
            }
        }
        path.reverse();
        dests.push((doc, path));
    }
    Ok(dests)
}

pub fn is_ancestor_of(db: &Db, candidate_ancestor: &str, target: &str) -> Result<bool, rusqlite::Error> {
    if candidate_ancestor == target {
        return Ok(true);
    }
    let conn = db.lock();
    let found: Option<i64> = conn
        .query_row(
            "WITH RECURSIVE up(id, parent_id) AS (
                 SELECT id, parent_id FROM documents WHERE id = ?1
                 UNION ALL
                 SELECT p.id, p.parent_id FROM documents p JOIN up ON p.id = up.parent_id
             )
             SELECT 1 FROM up WHERE id = ?2 LIMIT 1",
            params![target, candidate_ancestor],
            |r| r.get(0),
        )
        .optional()?;
    Ok(found.is_some())
}

pub fn move_document(
    db: &Db,
    user_id: &str,
    document_id: &str,
    new_parent_id: Option<&str>,
) -> Result<(), &'static str> {
    let Some(doc) = get_document(db, user_id, document_id).map_err(|_| "db")? else {
        return Err("not_found");
    };
    if !doc.role.can(Action::Share) {
        return Err("forbidden");
    }

    match new_parent_id {
        None => {
            // Only direct owner can move a document to root
            if doc.owner_id != user_id {
                return Err("forbidden");
            }
            let conn = db.lock();
            conn.execute(
                "UPDATE documents SET parent_id = NULL, position = NULL WHERE id = ?1",
                params![document_id],
            )
            .map_err(|_| "db")?;
            Ok(())
        }
        Some(pid) => {
            if is_ancestor_of(db, document_id, pid).map_err(|_| "db")? {
                return Err("cycle");
            }
            let parent_role = get_document_role(db, user_id, pid).map_err(|_| "db")?;
            if !can(parent_role, Action::Write) {
                return Err("forbidden");
            }
            let conn = db.lock();
            let max_pos: Option<i64> = conn
                .query_row(
                    "SELECT MAX(position) FROM documents WHERE parent_id = ?1",
                    params![pid],
                    |r| r.get(0),
                )
                .optional()
                .map_err(|_| "db")?
                .flatten();
            let pos = max_pos.unwrap_or(-1) + 1;
            conn.execute(
                "UPDATE documents SET parent_id = ?1, position = ?2 WHERE id = ?3",
                params![pid, pos, document_id],
            )
            .map_err(|_| "db")?;
            Ok(())
        }
    }
}

/// Reorders or moves `document_id` before/after `sibling_id`.
pub fn place_document(
    db: &Db,
    user_id: &str,
    document_id: &str,
    sibling_id: &str,
    place: &str,
) -> Result<(), &'static str> {
    if document_id == sibling_id || (place != "before" && place != "after") {
        return Err("invalid");
    }
    let Some(doc) = get_document(db, user_id, document_id).map_err(|_| "db")? else {
        return Err("not_found");
    };
    let Some(sibling) = get_document(db, user_id, sibling_id).map_err(|_| "db")? else {
        return Err("not_found");
    };
    let Some(target_parent) = sibling.parent_id.as_deref() else {
        return Err("forbidden");
    };

    if doc.parent_id.as_deref() != Some(target_parent) {
        move_document(db, user_id, document_id, Some(target_parent))?;
    } else {
        let parent_role = get_document_role(db, user_id, target_parent).map_err(|_| "db")?;
        if !can(parent_role, Action::Write) {
            return Err("forbidden");
        }
    }

    let conn = db.lock();
    let mut stmt = conn
        .prepare(
            "SELECT id FROM documents
             WHERE parent_id = ?1 AND deleted_at IS NULL
             ORDER BY COALESCE(position, 2147483647) ASC, inserted_at ASC, id ASC",
        )
        .map_err(|_| "db")?;
    let mut ids: Vec<String> = stmt
        .query_map(params![target_parent], |r| r.get(0))
        .map_err(|_| "db")?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|_| "db")?;
    drop(stmt);

    ids.retain(|id| id != document_id);
    let idx = ids
        .iter()
        .position(|id| id == sibling_id)
        .ok_or("not_found")?;
    let insert_at = if place == "before" { idx } else { idx + 1 };
    ids.insert(insert_at, document_id.to_string());

    for (pos, id) in ids.iter().enumerate() {
        conn.execute(
            "UPDATE documents SET position = ?1 WHERE id = ?2",
            params![pos as i64, id],
        )
        .map_err(|_| "db")?;
    }

    Ok(())
}
