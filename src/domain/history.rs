use rusqlite::{OptionalExtension, params};
use serde::{Deserialize, Serialize};
use yrs::{Doc, merge_updates_v1};

use crate::{
    db::{Db, now_iso},
    domain::content::{Block, decode_doc_from_updates, encode_full_state, read_blocks},
};

const MINUTE: i64 = 60;
const HOUR: i64 = 3_600;
const DAY: i64 = 86_400;

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct VersionPoint {
    pub id: i64,
    pub started_at: String,
    pub ended_at: String,
}

pub fn append_update(
    db: &Db,
    document_id: &str,
    data: &[u8],
    started_at: &str,
    ended_at: &str,
) -> Result<i64, rusqlite::Error> {
    let conn = db.lock();
    conn.execute(
        "INSERT INTO document_updates (document_id, data, started_at, ended_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![document_id, data, started_at, ended_at],
    )?;
    Ok(conn.last_insert_rowid())
}

pub fn load_doc(db: &Db, document_id: &str) -> Result<Option<Doc>, rusqlite::Error> {
    let conn = db.lock();
    let row: Option<(Option<Vec<u8>>, i64)> = conn
        .query_row(
            "SELECT snapshot, snapshot_update_id FROM documents WHERE id = ?1",
            params![document_id],
            |r| Ok((r.get(0)?, r.get(1)?)),
        )
        .optional()?;
    let Some((snapshot, after_id)) = row else {
        return Ok(None);
    };

    let mut stmt = conn.prepare(
        "SELECT data FROM document_updates
         WHERE document_id = ?1 AND id > ?2
         ORDER BY id ASC",
    )?;
    let tail: Vec<Vec<u8>> = stmt
        .query_map(params![document_id, after_id], |r| r.get(0))?
        .collect::<Result<Vec<_>, _>>()?;

    Ok(Some(decode_doc_from_updates(snapshot.as_deref(), &tail)))
}

pub fn load_blocks(db: &Db, document_id: &str) -> Result<Option<Vec<Block>>, rusqlite::Error> {
    Ok(load_doc(db, document_id)?.map(|doc| read_blocks(&doc)))
}

/// Folds tail updates into the document snapshot and thins older updates into
/// minute / hour / day / week buckets (matching Padocs `Document.History`).
pub fn compact(db: &Db, document_id: &str) -> Result<(), rusqlite::Error> {
    compact_at(db, document_id, jiff::Timestamp::now().as_second())
}

pub fn compact_at(db: &Db, document_id: &str, now_secs: i64) -> Result<(), rusqlite::Error> {
    let (snapshot, snapshot_update_id, updates): (Option<Vec<u8>>, i64, Vec<(i64, Vec<u8>)>) = {
        let conn = db.lock();
        let Some((snap, after_id)) = conn
            .query_row(
                "SELECT snapshot, snapshot_update_id FROM documents WHERE id = ?1",
                params![document_id],
                |r| Ok((r.get::<_, Option<Vec<u8>>>(0)?, r.get::<_, i64>(1)?)),
            )
            .optional()?
        else {
            return Ok(());
        };
        let mut stmt = conn.prepare(
            "SELECT id, data FROM document_updates
             WHERE document_id = ?1 AND id > ?2
             ORDER BY id ASC",
        )?;
        let ups = stmt
            .query_map(params![document_id, after_id], |r| {
                Ok((r.get::<_, i64>(0)?, r.get::<_, Vec<u8>>(1)?))
            })?
            .collect::<Result<Vec<_>, _>>()?;
        (snap, after_id, ups)
    };

    if let Some(&(last_id, _)) = updates.last() {
        let raw_tail: Vec<Vec<u8>> = updates.into_iter().map(|(_, d)| d).collect();
        let doc = decode_doc_from_updates(snapshot.as_deref(), &raw_tail);
        let merged_snapshot = encode_full_state(&doc);

        let conn = db.lock();
        let changed = conn.execute(
            "UPDATE documents SET snapshot = ?1, snapshot_update_id = ?2
             WHERE id = ?3 AND snapshot_update_id = ?4",
            params![&merged_snapshot, last_id, document_id, snapshot_update_id],
        )?;
        if changed == 0 {
            return Ok(());
        }
    }

    thin_at(db, document_id, now_secs)
}

fn bucket_for(ended_at_iso: &str, now_secs: i64) -> (i64, i64) {
    let ts = ended_at_iso
        .parse::<jiff::Timestamp>()
        .map(|t| t.as_second())
        .unwrap_or(now_secs);
    let age = (now_secs - ts).max(0);
    let size = if age < HOUR {
        MINUTE
    } else if age < DAY {
        HOUR
    } else if age < 30 * DAY {
        DAY
    } else {
        7 * DAY
    };
    (size, ts.div_euclid(size))
}

#[allow(dead_code)]
pub fn thin(db: &Db, document_id: &str) -> Result<(), rusqlite::Error> {
    thin_at(db, document_id, jiff::Timestamp::now().as_second())
}

pub fn thin_at(db: &Db, document_id: &str, now_secs: i64) -> Result<(), rusqlite::Error> {
    let rows: Vec<(i64, String, String)> = {
        let conn = db.lock();
        let mut stmt = conn.prepare(
            "SELECT u.id, u.started_at, u.ended_at
             FROM document_updates u
             JOIN documents d ON d.id = u.document_id
             WHERE u.document_id = ?1 AND u.id <= d.snapshot_update_id
             ORDER BY u.id ASC",
        )?;
        stmt.query_map(params![document_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<Vec<_>, _>>()?
    };

    // Group consecutive updates in the same time bucket
    let mut runs: Vec<Vec<(i64, String, String)>> = Vec::new();
    let mut current_bucket: Option<(i64, i64)> = None;
    for row in rows {
        let b = bucket_for(&row.2, now_secs);
        if current_bucket == Some(b) {
            if let Some(last) = runs.last_mut() {
                last.push(row);
            }
        } else {
            current_bucket = Some(b);
            runs.push(vec![row]);
        }
    }

    for run in runs {
        if run.len() < 2 {
            continue;
        }
        let ids: Vec<i64> = run.iter().map(|r| r.0).collect();
        let first_started = run[0].1.clone();
        let last_id = *ids.last().unwrap();

        let datas: Vec<Vec<u8>> = {
            let conn = db.lock();
            let placeholders = vec!["?"; ids.len()].join(",");
            let sql = format!(
                "SELECT data FROM document_updates WHERE id IN ({placeholders}) ORDER BY id ASC"
            );
            let mut stmt = conn.prepare(&sql)?;
            stmt.query_map(rusqlite::params_from_iter(ids.iter()), |r| r.get(0))?
                .collect::<Result<Vec<_>, _>>()?
        };

        let slices: Vec<&[u8]> = datas.iter().map(|v| v.as_slice()).collect();
        if let Ok(merged) = merge_updates_v1(&slices) {
            let conn = db.lock();
            conn.execute(
                "UPDATE document_updates SET data = ?1, started_at = ?2 WHERE id = ?3",
                params![&merged, &first_started, last_id],
            )?;
            for old_id in &ids[..ids.len() - 1] {
                conn.execute("DELETE FROM document_updates WHERE id = ?1", params![old_id])?;
            }
        }
    }

    Ok(())
}

/// Returns history version points, newest first, grouped by time bucket.
pub fn versions(db: &Db, document_id: &str) -> Result<Vec<VersionPoint>, rusqlite::Error> {
    versions_at(db, document_id, jiff::Timestamp::now().as_second())
}

pub fn versions_at(
    db: &Db,
    document_id: &str,
    now_secs: i64,
) -> Result<Vec<VersionPoint>, rusqlite::Error> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "SELECT id, started_at, ended_at
         FROM document_updates
         WHERE document_id = ?1
         ORDER BY id ASC",
    )?;
    let rows: Vec<(i64, String, String)> = stmt
        .query_map(params![document_id], |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)))?
        .collect::<Result<Vec<_>, _>>()?;

    let mut points: Vec<VersionPoint> = Vec::new();
    let mut last_bucket: Option<(i64, i64)> = None;
    for (id, started_at, ended_at) in rows {
        let b = bucket_for(&ended_at, now_secs);
        if last_bucket == Some(b) {
            if let Some(last) = points.last_mut() {
                last.id = id;
                last.ended_at = ended_at;
            }
        } else {
            last_bucket = Some(b);
            points.push(VersionPoint {
                id,
                started_at,
                ended_at,
            });
        }
    }
    points.reverse();
    Ok(points)
}

/// Replays Yrs updates up to `update_id` inclusive and returns the raw Yjs state binary
/// (used by BlockNote's read-only historical version viewer).
pub fn state_at_version(
    db: &Db,
    document_id: &str,
    update_id: i64,
) -> Result<Option<(Vec<u8>, String)>, rusqlite::Error> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "SELECT id, data, ended_at FROM document_updates
         WHERE document_id = ?1 AND id <= ?2
         ORDER BY id ASC",
    )?;
    let rows: Vec<(i64, Vec<u8>, String)> = stmt
        .query_map(params![document_id, update_id], |r| {
            Ok((r.get(0)?, r.get(1)?, r.get(2)?))
        })?
        .collect::<Result<Vec<_>, _>>()?;

    let Some((last_id, _, ended_at)) = rows.last() else {
        return Ok(None);
    };
    if *last_id != update_id {
        return Ok(None);
    }
    let ended_at = ended_at.clone();
    let updates: Vec<Vec<u8>> = rows.into_iter().map(|(_, d, _)| d).collect();
    let doc = decode_doc_from_updates(None, &updates);
    Ok(Some((encode_full_state(&doc), ended_at)))
}

/// Replays Yrs updates up to `update_id` inclusive and returns the blocks at that version.
#[allow(dead_code)]
pub fn blocks_at_version(
    db: &Db,
    document_id: &str,
    update_id: i64,
) -> Result<Option<(Vec<Block>, String)>, rusqlite::Error> {
    let Some((state, ended_at)) = state_at_version(db, document_id, update_id)? else {
        return Ok(None);
    };
    let doc = decode_doc_from_updates(Some(&state), &[]);
    Ok(Some((read_blocks(&doc), ended_at)))
}

pub fn count_uncompacted(db: &Db, document_id: &str) -> Result<i64, rusqlite::Error> {
    let conn = db.lock();
    conn.query_row(
        "SELECT COUNT(*) FROM document_updates u
         JOIN documents d ON d.id = u.document_id
         WHERE u.document_id = ?1 AND u.id > d.snapshot_update_id",
        params![document_id],
        |r| r.get(0),
    )
}

pub fn now_dated_title(locale: &str) -> String {
    let now = jiff::Timestamp::now();
    let date = now.strftime("%Y-%m-%d").to_string();
    if locale.starts_with("fr") {
        let fr_date = now.strftime("%d/%m/%Y").to_string();
        format!("Notes du {fr_date}")
    } else {
        format!("Notes from {date}")
    }
}

pub fn save_initial_blocks(db: &Db, document_id: &str, blocks: &[Block]) -> Result<(), rusqlite::Error> {
    let doc = Doc::new();
    if let Some(update) = crate::domain::content::apply_blocks_to_doc(&doc, blocks) {
        let now = now_iso();
        append_update(db, document_id, &update, &now, &now)?;
        let _ = compact(db, document_id);
    }
    Ok(())
}
