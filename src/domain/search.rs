use std::collections::HashSet;

use rusqlite::{OptionalExtension, params};
use rust_stemmers::{Algorithm, Stemmer};
use unicode_normalization::UnicodeNormalization;

use crate::{
    db::Db,
    domain::{
        documents::DocumentSummary,
        policy::Role,
        tags::list_tags_for_documents,
    },
};

const MAX_WORD_BYTES: usize = 40;
const PREFIX_MIN_LEN: usize = 2;
const SEARCH_LIMIT: i64 = 20;

#[derive(Debug, Clone)]
pub enum SnippetSegment {
    Plain(String),
    Mark(String),
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub document: DocumentSummary,
    pub snippet: Vec<SnippetSegment>,
}

/// Analyze text using French Snowball stemmer + accent folding (matching Padocs).
pub fn analyze(text: &str) -> Vec<String> {
    let stemmer = Stemmer::create(Algorithm::French);
    let mut out = Vec::new();
    let mut current = String::new();

    for ch in text.chars() {
        if ch.is_alphanumeric() {
            for lc in ch.to_lowercase() {
                current.push(lc);
            }
        } else if !current.is_empty() {
            if current.len() <= MAX_WORD_BYTES {
                let stemmed = stem_word(&stemmer, &current);
                if !stemmed.is_empty() {
                    out.push(stemmed);
                }
            }
            current.clear();
        }
    }
    if !current.is_empty() && current.len() <= MAX_WORD_BYTES {
        let stemmed = stem_word(&stemmer, &current);
        if !stemmed.is_empty() {
            out.push(stemmed);
        }
    }
    out
}

fn stem_word(stemmer: &Stemmer, lower: &str) -> String {
    let stemmed = stemmer.stem(lower);
    fold_accents(&stemmed)
}

fn fold_accents(word: &str) -> String {
    if word.is_ascii() {
        return word.to_string();
    }
    let replaced = word
        .replace('œ', "oe")
        .replace('æ', "ae")
        .replace('ß', "ss");
    replaced
        .nfd()
        .filter(|c| !unicode_normalization::char::is_combining_mark(*c))
        .collect()
}

pub fn index_document(
    db: &Db,
    document_id: &str,
    title: &str,
    plain_text: &str,
    updated_at: &str,
) -> Result<(), rusqlite::Error> {
    let title_stems = analyze(title).join(" ");
    let body_stems = analyze(plain_text).join(" ");

    let conn = db.lock();
    let old_rowid: Option<i64> = conn
        .query_row(
            "SELECT id FROM search_documents WHERE document_id = ?1",
            params![document_id],
            |r| r.get(0),
        )
        .optional()?;

    if let Some(rowid) = old_rowid {
        conn.execute("DELETE FROM search_index WHERE rowid = ?1", params![rowid])?;
        conn.execute(
            "UPDATE search_documents SET text = ?1, indexed_at = ?2 WHERE id = ?3",
            params![plain_text, updated_at, rowid],
        )?;
        conn.execute(
            "INSERT INTO search_index (rowid, title, body) VALUES (?1, ?2, ?3)",
            params![rowid, &title_stems, &body_stems],
        )?;
    } else {
        conn.execute(
            "INSERT INTO search_documents (document_id, text, indexed_at) VALUES (?1, ?2, ?3)",
            params![document_id, plain_text, updated_at],
        )?;
        let rowid = conn.last_insert_rowid();
        conn.execute(
            "INSERT INTO search_index (rowid, title, body) VALUES (?1, ?2, ?3)",
            params![rowid, &title_stems, &body_stems],
        )?;
    }

    Ok(())
}

pub fn remove_from_index(db: &Db, document_id: &str) -> Result<(), rusqlite::Error> {
    let conn = db.lock();
    if let Some(rowid) = conn
        .query_row(
            "SELECT id FROM search_documents WHERE document_id = ?1",
            params![document_id],
            |r| r.get::<_, i64>(0),
        )
        .optional()?
    {
        conn.execute("DELETE FROM search_index WHERE rowid = ?1", params![rowid])?;
        conn.execute("DELETE FROM search_documents WHERE id = ?1", params![rowid])?;
    }
    Ok(())
}

#[derive(Debug)]
struct ParsedQuery {
    fts_match: String,
    terms: Vec<(String, bool)>, // (stem, is_prefix)
}

fn parse_query(raw: &str) -> Option<ParsedQuery> {
    let cleaned = raw.replace(['\'', '’'], " ");
    let mut included: Vec<Vec<String>> = Vec::new();
    let mut excluded: Vec<Vec<String>> = Vec::new();
    let mut last_prefix: Option<String> = None;

    let mut chars = cleaned.chars().peekable();
    while let Some(&c) = chars.peek() {
        if c.is_whitespace() {
            chars.next();
            continue;
        }
        let neg = if c == '-' {
            chars.next();
            true
        } else {
            false
        };
        if chars.peek() == Some(&'"') {
            chars.next();
            let mut phrase = String::new();
            for ch in chars.by_ref() {
                if ch == '"' {
                    break;
                }
                phrase.push(ch);
            }
            last_prefix = None;
            let stems = analyze(&phrase);
            if !stems.is_empty() {
                if neg {
                    excluded.push(stems);
                } else {
                    included.push(stems);
                }
            }
        } else {
            let mut word = String::new();
            while let Some(&ch) = chars.peek() {
                if ch.is_whitespace() || ch == '"' {
                    break;
                }
                word.push(ch);
                chars.next();
            }
            let stems = analyze(&word);
            let is_plain = !neg
                && stems.len() == 1
                && word.chars().all(|ch| ch.is_alphanumeric())
                && stems[0].chars().count() >= PREFIX_MIN_LEN;
            last_prefix = if is_plain {
                Some(stems[0].clone())
            } else {
                None
            };
            if !stems.is_empty() {
                if neg {
                    excluded.push(stems);
                } else {
                    included.push(stems);
                }
            }
        }
    }

    if included.is_empty() {
        return None;
    }

    let mut disjuncts = Vec::new();
    let mut terms = Vec::new();
    for stems in &included {
        let phrase = format!("\"{}\"", stems.join(" "));
        disjuncts.push(phrase);
        for s in stems {
            terms.push((s.clone(), false));
        }
    }
    if let Some(stem) = last_prefix {
        disjuncts.push(format!("\"{stem}\"*"));
        terms.push((stem, true));
    }

    let mut fts_match = format!("({})", disjuncts.join(" OR "));
    for ex in excluded {
        fts_match.push_str(&format!(" NOT \"{}\"", ex.join(" ")));
    }

    Some(ParsedQuery {
        fts_match: format!("({fts_match})"),
        terms,
    })
}

pub fn search_documents(
    db: &Db,
    user_id: &str,
    query: &str,
    tag_id: Option<&str>,
    root_id: Option<&str>,
    scope: Option<&str>,
) -> Result<Vec<SearchHit>, rusqlite::Error> {
    let Some(parsed) = parse_query(query) else {
        return Ok(Vec::new());
    };

    let rows: Vec<(DocumentSummary, String)> = {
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
                    d.public_token, d.deleted_at, d.inserted_at, d.updated_at, br.rank, s.text
             FROM search_index idx
             JOIN search_documents s ON s.id = idx.rowid
             JOIN documents d ON d.id = s.document_id
             JOIN best_roles br ON br.id = d.id
             WHERE search_index MATCH ?2
               AND d.deleted_at IS NULL",
        );

        let mut bind_params: Vec<rusqlite::types::Value> = vec![
            user_id.to_string().into(),
            parsed.fts_match.clone().into(),
        ];

        if let Some(tid) = tag_id {
            bind_params.push(tid.to_string().into());
            let idx = bind_params.len();
            sql.push_str(&format!(
                " AND EXISTS (SELECT 1 FROM documents_tags dt WHERE dt.document_id = d.id AND dt.tag_id = ?{idx})"
            ));
        }

        if let Some(rid) = root_id {
            bind_params.push(rid.to_string().into());
            let idx = bind_params.len();
            sql.push_str(&format!(
                " AND d.id IN (
                    WITH RECURSIVE sub(id) AS (
                        SELECT id FROM documents WHERE id = ?{idx} AND deleted_at IS NULL
                        UNION ALL
                        SELECT c.id FROM documents c JOIN sub ON c.parent_id = sub.id WHERE c.deleted_at IS NULL
                    ) SELECT id FROM sub
                )"
            ));
        }

        match scope {
            Some("own") => {
                sql.push_str(" AND d.owner_id = ?1");
            }
            Some("shared") => {
                sql.push_str(" AND d.owner_id != ?1");
            }
            _ => {}
        }

        sql.push_str(&format!(" ORDER BY idx.rank LIMIT {SEARCH_LIMIT}"));

        let mut stmt = conn.prepare(&sql)?;
        let mapped = stmt.query_map(rusqlite::params_from_iter(bind_params), |r| {
            let rank: i64 = r.get(10)?;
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
                    role: Role::from_rank(rank).unwrap_or(Role::Viewer),
                    has_children: false,
                    tags: Vec::new(),
                },
                r.get::<_, String>(11)?,
            ))
        })?;
        mapped.collect::<Result<Vec<_>, _>>()?
    };

    let ids: Vec<String> = rows.iter().map(|(d, _)| d.id.clone()).collect();
    let mut tags_map = list_tags_for_documents(db, &ids)?;

    let mut hits = Vec::with_capacity(rows.len());
    for (mut doc, text) in rows {
        doc.tags = tags_map.remove(&doc.id).unwrap_or_default();
        let snippet = build_snippet(&text, &parsed.terms);
        hits.push(SearchHit {
            document: doc,
            snippet,
        });
    }
    Ok(hits)
}

pub fn build_snippet(text: &str, terms: &[(String, bool)]) -> Vec<SnippetSegment> {
    if text.trim().is_empty() || terms.is_empty() {
        return Vec::new();
    }
    let stemmer = Stemmer::create(Algorithm::French);
    let exact: HashSet<&str> = terms
        .iter()
        .filter(|(_, p)| !p)
        .map(|(s, _)| s.as_str())
        .collect();
    let prefixes: Vec<&str> = terms
        .iter()
        .filter(|(_, p)| *p)
        .map(|(s, _)| s.as_str())
        .collect();

    // Find all matching (start, end, matched_stem) spans in text
    let mut matches: Vec<(usize, usize, String)> = Vec::new();
    let mut word_start: Option<usize> = None;
    for (i, ch) in text.char_indices() {
        if ch.is_alphanumeric() {
            if word_start.is_none() {
                word_start = Some(i);
            }
        } else if let Some(start) = word_start.take() {
            let word = &text[start..i];
            if let Some(stem) = matched_word_stem(&stemmer, word, &exact, &prefixes) {
                matches.push((start, i, stem));
            }
        }
    }
    if let Some(start) = word_start {
        let word = &text[start..];
        if let Some(stem) = matched_word_stem(&stemmer, word, &exact, &prefixes) {
            matches.push((start, text.len(), stem));
        }
    }

    if matches.is_empty() {
        return Vec::new();
    }

    // Choose the 180-byte window holding the most distinct matched stems
    let mut best_anchor = matches[0].0;
    let mut best_distinct = 0usize;
    for &(start, _, _) in &matches {
        let win_end = start.saturating_add(180);
        let mut distinct = HashSet::new();
        for (s, _, st) in &matches {
            if *s >= start && *s < win_end {
                distinct.insert(st.as_str());
            }
        }
        if distinct.len() > best_distinct {
            best_distinct = distinct.len();
            best_anchor = start;
        }
    }

    let window_start = floor_char_boundary(text, best_anchor.saturating_sub(40));
    let window_end = ceil_char_boundary(text, (window_start + 200).min(text.len()));

    let mut segments = Vec::new();
    if window_start > 0 {
        segments.push(SnippetSegment::Plain("…".to_string()));
    }

    let mut cursor = window_start;
    for (s, e, _) in matches {
        if e <= window_start {
            continue;
        }
        if s >= window_end {
            break;
        }
        let s = s.max(window_start);
        let e = e.min(window_end);
        if s > cursor {
            segments.push(SnippetSegment::Plain(text[cursor..s].replace('\n', " ")));
        }
        segments.push(SnippetSegment::Mark(text[s..e].to_string()));
        cursor = e;
    }
    if cursor < window_end {
        segments.push(SnippetSegment::Plain(
            text[cursor..window_end].replace('\n', " "),
        ));
    }
    if window_end < text.len() {
        segments.push(SnippetSegment::Plain("…".to_string()));
    }
    segments
}

fn matched_word_stem(
    stemmer: &Stemmer,
    word: &str,
    exact: &HashSet<&str>,
    prefixes: &[&str],
) -> Option<String> {
    if word.len() > MAX_WORD_BYTES {
        return None;
    }
    let lower = word.to_lowercase();
    let stem = stem_word(stemmer, &lower);
    if exact.contains(stem.as_str()) || prefixes.iter().any(|p| stem.starts_with(p)) {
        Some(stem)
    } else {
        None
    }
}

fn floor_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx > 0 && !s.is_char_boundary(idx) {
        idx -= 1;
    }
    idx
}

fn ceil_char_boundary(s: &str, mut idx: usize) -> usize {
    idx = idx.min(s.len());
    while idx < s.len() && !s.is_char_boundary(idx) {
        idx += 1;
    }
    idx
}
