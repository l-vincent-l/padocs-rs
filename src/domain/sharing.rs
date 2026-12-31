use std::collections::{HashMap, HashSet};

use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore;
use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use uuid::Uuid;

use crate::{
    db::{Db, now_iso},
    domain::{
        accounts::get_user_by_email,
        documents::{DocumentSummary, get_document, get_document_role},
        policy::{Action, Role, can},
        tree::list_ancestors,
    },
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct Member {
    pub id: String,
    pub user_id: String,
    pub email: String,
    pub role: Role,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct InheritedAccess {
    pub user_id: String,
    pub email: String,
    pub role: Role,
    pub from_id: Option<String>,
    pub from_title: Option<String>,
}

pub fn list_members(db: &Db, user_id: &str, document_id: &str) -> Result<Vec<Member>, rusqlite::Error> {
    let role = get_document_role(db, user_id, document_id)?;
    if !can(role, Action::Share) {
        return Ok(Vec::new());
    }
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "SELECT m.id, u.id, u.email, m.role
         FROM memberships m
         JOIN users u ON u.id = m.user_id
         WHERE m.document_id = ?1
         ORDER BY u.email ASC",
    )?;
    let rows = stmt.query_map(params![document_id], |r| {
        let role_str: String = r.get(3)?;
        Ok(Member {
            id: r.get(0)?,
            user_id: r.get(1)?,
            email: r.get(2)?,
            role: Role::from_str(&role_str).unwrap_or(Role::Viewer),
        })
    })?;
    rows.collect()
}

pub fn list_inherited_accesses(
    db: &Db,
    user_id: &str,
    document: &DocumentSummary,
) -> Result<Vec<InheritedAccess>, rusqlite::Error> {
    if !document.role.can(Action::Share) {
        return Ok(Vec::new());
    }
    let Some(ref parent_id) = document.parent_id else {
        return Ok(Vec::new());
    };

    let readable_ancestors: HashSet<String> = list_ancestors(db, user_id, document)?
        .into_iter()
        .map(|a| a.id)
        .collect();

    let conn = db.lock();
    let mut stmt = conn.prepare(
        "WITH RECURSIVE anc(id, parent_id, depth) AS (
             SELECT id, parent_id, 0 FROM documents WHERE id = ?1
             UNION ALL
             SELECT p.id, p.parent_id, anc.depth + 1
             FROM documents p JOIN anc ON p.id = anc.parent_id
         )
         SELECT u.id, u.email, 3 AS rank, anc.depth, d.id, d.title
         FROM anc
         JOIN documents d ON d.id = anc.id
         JOIN users u ON u.id = d.owner_id
         UNION ALL
         SELECT u.id, u.email, CASE m.role WHEN 'editor' THEN 2 ELSE 1 END AS rank, anc.depth, d.id, d.title
         FROM anc
         JOIN documents d ON d.id = anc.id
         JOIN memberships m ON m.document_id = d.id
         JOIN users u ON u.id = m.user_id",
    )?;

    let mut best: HashMap<String, (String, i64, i64, String, Option<String>)> = HashMap::new();
    let rows = stmt.query_map(params![parent_id], |r| {
        Ok((
            r.get::<_, String>(0)?,
            r.get::<_, String>(1)?,
            r.get::<_, i64>(2)?,
            r.get::<_, i64>(3)?,
            r.get::<_, String>(4)?,
            r.get::<_, Option<String>>(5)?,
        ))
    })?;
    for row in rows {
        let (uid, email, rank, depth, from_id, from_title) = row?;
        best.entry(uid)
            .and_modify(|e| {
                if rank > e.1 || (rank == e.1 && depth < e.2) {
                    *e = (email.clone(), rank, depth, from_id.clone(), from_title.clone());
                }
            })
            .or_insert((email, rank, depth, from_id, from_title));
    }

    let mut list: Vec<InheritedAccess> = best
        .into_iter()
        .map(|(uid, (email, rank, _depth, from_id, from_title))| {
            let can_see = readable_ancestors.contains(&from_id);
            InheritedAccess {
                user_id: uid,
                email,
                role: Role::from_rank(rank).unwrap_or(Role::Viewer),
                from_id: if can_see { Some(from_id) } else { None },
                from_title: if can_see { from_title } else { None },
            }
        })
        .collect();
    list.sort_by(|a, b| a.email.cmp(&b.email));
    Ok(list)
}

pub fn share_document(
    db: &Db,
    owner_id: &str,
    document_id: &str,
    email: &str,
    role_str: &str,
) -> Result<Member, &'static str> {
    let role = match role_str {
        "editor" => Role::Editor,
        "viewer" => Role::Viewer,
        _ => return Err("invalid_role"),
    };
    let Some(doc) = get_document(db, owner_id, document_id).map_err(|_| "db")? else {
        return Err("not_found");
    };
    if !doc.role.can(Action::Share) {
        return Err("forbidden");
    }
    let Some(target) = get_user_by_email(db, email).map_err(|_| "db")? else {
        return Err("no_such_user");
    };
    if target.id == owner_id || target.id == doc.owner_id {
        return Err("is_owner");
    }
    if target.confirmed_at.is_none() {
        return Err("unconfirmed");
    }

    let conn = db.lock();
    conn.execute(
        "INSERT INTO memberships (id, document_id, user_id, role, inserted_at)
         VALUES (?1, ?2, ?3, ?4, ?5)
         ON CONFLICT(document_id, user_id) DO UPDATE SET role = ?4",
        params![
            Uuid::new_v4().to_string(),
            document_id,
            &target.id,
            role.as_str(),
            now_iso()
        ],
    )
    .map_err(|_| "db")?;

    let id: String = conn
        .query_row(
            "SELECT id FROM memberships WHERE document_id = ?1 AND user_id = ?2",
            params![document_id, &target.id],
            |r| r.get(0),
        )
        .map_err(|_| "db")?;

    Ok(Member {
        id,
        user_id: target.id,
        email: target.email,
        role,
    })
}

pub fn change_member_role(
    db: &Db,
    owner_id: &str,
    membership_id: &str,
    role_str: &str,
) -> Result<String, &'static str> {
    let role = match role_str {
        "editor" => "editor",
        "viewer" => "viewer",
        _ => return Err("invalid_role"),
    };
    let doc_id: String = {
        let conn = db.lock();
        conn.query_row(
            "SELECT document_id FROM memberships WHERE id = ?1",
            params![membership_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "db")?
        .ok_or("not_found")?
    };

    let owner_role = get_document_role(db, owner_id, &doc_id).map_err(|_| "db")?;
    if !can(owner_role, Action::Share) {
        return Err("forbidden");
    }

    let conn = db.lock();
    conn.execute(
        "UPDATE memberships SET role = ?1 WHERE id = ?2",
        params![role, membership_id],
    )
    .map_err(|_| "db")?;

    Ok(doc_id)
}

pub fn remove_member(
    db: &Db,
    owner_id: &str,
    membership_id: &str,
) -> Result<String, &'static str> {
    let doc_id: String = {
        let conn = db.lock();
        conn.query_row(
            "SELECT document_id FROM memberships WHERE id = ?1",
            params![membership_id],
            |r| r.get(0),
        )
        .optional()
        .map_err(|_| "db")?
        .ok_or("not_found")?
    };
    let owner_role = get_document_role(db, owner_id, &doc_id).map_err(|_| "db")?;
    if !can(owner_role, Action::Share) {
        return Err("forbidden");
    }
    let conn = db.lock();
    conn.execute("DELETE FROM memberships WHERE id = ?1", params![membership_id])
        .map_err(|_| "db")?;
    Ok(doc_id)
}

// --- Public share link -------------------------------------------------------

pub fn enable_public_link(
    db: &Db,
    user_id: &str,
    document_id: &str,
) -> Result<String, &'static str> {
    let role = get_document_role(db, user_id, document_id).map_err(|_| "db")?;
    if !can(role, Action::Share) {
        return Err("forbidden");
    }
    let mut raw = [0u8; 18];
    rand::thread_rng().fill_bytes(&mut raw);
    let token = URL_SAFE_NO_PAD.encode(raw);

    let conn = db.lock();
    conn.execute(
        "UPDATE documents SET public_token = ?1 WHERE id = ?2 AND deleted_at IS NULL",
        params![&token, document_id],
    )
    .map_err(|_| "db")?;
    Ok(token)
}

pub fn disable_public_link(
    db: &Db,
    user_id: &str,
    document_id: &str,
) -> Result<(), &'static str> {
    let role = get_document_role(db, user_id, document_id).map_err(|_| "db")?;
    if !can(role, Action::Share) {
        return Err("forbidden");
    }
    let conn = db.lock();
    conn.execute(
        "UPDATE documents SET public_token = NULL WHERE id = ?1 AND deleted_at IS NULL",
        params![document_id],
    )
    .map_err(|_| "db")?;
    Ok(())
}

#[cfg(test)]
pub fn public_link_token(
    db: &Db,
    user_id: &str,
    document_id: &str,
) -> Result<Option<String>, &'static str> {
    let role = get_document_role(db, user_id, document_id).map_err(|_| "db")?;
    if !can(role, Action::Share) {
        return Err("forbidden");
    }
    let conn = db.lock();
    conn.query_row(
        "SELECT public_token FROM documents WHERE id = ?1 AND deleted_at IS NULL",
        params![document_id],
        |r| r.get(0),
    )
    .optional()
    .map_err(|_| "db")
    .map(|opt| opt.flatten())
}

pub fn get_public_document(
    db: &Db,
    token: &str,
) -> Result<Option<DocumentSummary>, rusqlite::Error> {
    if token.is_empty() {
        return Ok(None);
    }
    let conn = db.lock();
    conn.query_row(
        "SELECT id, owner_id, parent_id, title, excerpt, position, deleted_at, inserted_at, updated_at
         FROM documents
         WHERE public_token = ?1 AND deleted_at IS NULL",
        params![token],
        |r| {
            Ok(DocumentSummary {
                id: r.get(0)?,
                owner_id: r.get(1)?,
                parent_id: r.get(2)?,
                title: r.get(3)?,
                excerpt: r.get(4)?,
                position: r.get(5)?,
                public_token: None,
                deleted_at: r.get(6)?,
                inserted_at: r.get(7)?,
                updated_at: r.get(8)?,
                role: Role::Viewer,
                has_children: false,
                tags: Vec::new(),
            })
        },
    )
    .optional()
}
