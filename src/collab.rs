use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use yrs::{Doc, merge_updates_v1};

use crate::{
    db::{Db, now_iso},
    domain::{
        content::{
            Block, apply_blocks_to_doc, blocks_is_empty, blocks_to_excerpt, blocks_to_plain_text,
            read_blocks,
        },
        documents::{access_rights, save_excerpt_and_auto_title},
        history::{append_update, compact, count_uncompacted, load_doc, now_dated_title},
        policy::{Action, Role},
        trash::delete_empty_document,
    },
};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct PresencePeer {
    pub client_id: String,
    pub user_id: String,
    pub label: String,
    pub color: String,
    pub block_id: Option<String>,
    pub public: bool,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ServerMessage {
    Init {
        blocks: Vec<Block>,
        editable: bool,
        title: Option<String>,
        updated_at: String,
        peers: Vec<PresencePeer>,
        empty: bool,
    },
    Sync {
        blocks: Vec<Block>,
        sender_id: String,
        updated_at: String,
        title: Option<String>,
        empty: bool,
    },
    TitleChanged {
        title: Option<String>,
        updated_at: String,
    },
    Presence {
        peers: Vec<PresencePeer>,
    },
    AccessChanged {
        editable: bool,
    },
    Revoked,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ClientMessage {
    Update { blocks: Vec<Block> },
    Cursor { block_id: Option<String> },
    Ping,
}

struct RoomInner {
    doc: Doc,
    pending_updates: Vec<Vec<u8>>,
    pending_started_at: Option<String>,
    peers: HashMap<String, PresencePeer>,
    roles: HashMap<String, Role>,
    public_token: Option<String>,
    title: Option<String>,
    updated_at: String,
    locale: String,
}

pub struct DocRoom {
    pub document_id: String,
    inner: Mutex<RoomInner>,
    tx: broadcast::Sender<ServerMessage>,
}

impl DocRoom {
    pub fn subscribe(&self) -> broadcast::Receiver<ServerMessage> {
        self.tx.subscribe()
    }

    pub fn join(
        &self,
        client_id: String,
        user_id: String,
        label: String,
        public: bool,
    ) -> ServerMessage {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let color = peer_color(&user_id);
        let peer = PresencePeer {
            client_id: client_id.clone(),
            user_id: user_id.clone(),
            label,
            color,
            block_id: None,
            public,
        };
        inner.peers.insert(client_id, peer);
        let blocks = read_blocks(&inner.doc);
        let empty = blocks_is_empty(&blocks);
        let editable = !public
            && inner
                .roles
                .get(&user_id)
                .is_some_and(|r| r.can(Action::Write));
        let peers = visible_peers(&inner.peers, public);
        let init = ServerMessage::Init {
            blocks,
            editable,
            title: inner.title.clone(),
            updated_at: inner.updated_at.clone(),
            peers: peers.clone(),
            empty,
        };
        let _ = self.tx.send(ServerMessage::Presence {
            peers: visible_peers(&inner.peers, false),
        });
        init
    }

    pub fn leave(&self, client_id: &str) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.peers.remove(client_id);
        let remaining = inner.peers.len();
        let _ = self.tx.send(ServerMessage::Presence {
            peers: visible_peers(&inner.peers, false),
        });
        remaining
    }

    pub fn can_write(&self, user_id: &str, public: bool) -> bool {
        if public {
            return false;
        }
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .roles
            .get(user_id)
            .is_some_and(|r| r.can(Action::Write))
    }

    pub fn apply_client_blocks(
        &self,
        sender_id: &str,
        blocks: Vec<Block>,
        locale: &str,
    ) -> Option<Vec<Block>> {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let update = apply_blocks_to_doc(&inner.doc, &blocks)?;
        let now = now_iso();
        if inner.pending_started_at.is_none() {
            inner.pending_started_at = Some(now.clone());
        }
        inner.pending_updates.push(update);
        inner.updated_at = now.clone();
        inner.locale = locale.to_string();

        let canonical = read_blocks(&inner.doc);
        let empty = blocks_is_empty(&canonical);
        let _ = self.tx.send(ServerMessage::Sync {
            blocks: canonical.clone(),
            sender_id: sender_id.to_string(),
            updated_at: now,
            title: inner.title.clone(),
            empty,
        });
        Some(canonical)
    }

    pub fn update_cursor(&self, client_id: &str, block_id: Option<String>) {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(peer) = inner.peers.get_mut(client_id) {
            peer.block_id = block_id;
            let _ = self.tx.send(ServerMessage::Presence {
                peers: visible_peers(&inner.peers, false),
            });
        }
    }

    pub fn flush(&self, db: &Db) {
        let (pending, started_at, blocks, locale) = {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.pending_updates.is_empty() {
                return;
            }
            let pending = std::mem::take(&mut inner.pending_updates);
            let started_at = inner.pending_started_at.take().unwrap_or_else(now_iso);
            let blocks = read_blocks(&inner.doc);
            let locale = inner.locale.clone();
            (pending, started_at, blocks, locale)
        };

        let slices: Vec<&[u8]> = pending.iter().map(|v| v.as_slice()).collect();
        let merged = if slices.len() == 1 {
            pending[0].clone()
        } else {
            merge_updates_v1(&slices).unwrap_or_else(|_| pending.last().cloned().unwrap_or_default())
        };

        let ended_at = now_iso();
        if append_update(db, &self.document_id, &merged, &started_at, &ended_at).is_err() {
            return;
        }

        let excerpt = blocks_to_excerpt(&blocks);
        let plain = blocks_to_plain_text(&blocks);
        let dated = now_dated_title(&locale);
        if let Ok(Some((title, updated_at))) =
            save_excerpt_and_auto_title(db, &self.document_id, excerpt.as_deref(), &plain, &ended_at, &dated)
        {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            if inner.title != title {
                inner.title = title.clone();
                let _ = self.tx.send(ServerMessage::TitleChanged {
                    title,
                    updated_at: updated_at.clone(),
                });
            }
            inner.updated_at = updated_at;
        }

        if let Ok(count) = count_uncompacted(db, &self.document_id)
            && count >= 20
        {
            let _ = compact(db, &self.document_id);
        }
    }

    pub fn is_empty(&self) -> bool {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        blocks_is_empty(&read_blocks(&inner.doc))
    }

    pub fn peer_count(&self) -> usize {
        self.inner.lock().unwrap_or_else(|e| e.into_inner()).peers.len()
    }

    pub fn current_blocks(&self) -> Vec<Block> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        read_blocks(&inner.doc)
    }

    #[allow(dead_code)]
    pub fn peer_emails(&self) -> Vec<String> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let mut seen = std::collections::HashSet::new();
        inner
            .peers
            .values()
            .filter(|p| !p.public && seen.insert(p.user_id.clone()))
            .map(|p| p.label.clone())
            .collect()
    }
}

/// Global registry of active document rooms (one actor-like room per open document).
#[derive(Clone)]
pub struct CollabHub {
    rooms: Arc<Mutex<HashMap<String, Arc<DocRoom>>>>,
}

impl CollabHub {
    pub fn new() -> Self {
        Self {
            rooms: Arc::new(Mutex::new(HashMap::new())),
        }
    }

    pub fn get_or_open(&self, db: &Db, document_id: &str) -> Option<Arc<DocRoom>> {
        {
            let rooms = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(room) = rooms.get(document_id) {
                return Some(room.clone());
            }
        }

        let roles = access_rights(db, document_id).ok()??;
        let doc = load_doc(db, document_id).ok()??;
        let (title, updated_at, public_token): (Option<String>, String, Option<String>) = {
            let conn = db.lock();
            conn.query_row(
                "SELECT title, updated_at, public_token FROM documents WHERE id = ?1",
                rusqlite::params![document_id],
                |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
            )
            .ok()?
        };

        let (tx, _) = broadcast::channel(128);
        let room = Arc::new(DocRoom {
            document_id: document_id.to_string(),
            inner: Mutex::new(RoomInner {
                doc,
                pending_updates: Vec::new(),
                pending_started_at: None,
                peers: HashMap::new(),
                roles,
                public_token,
                title,
                updated_at,
                locale: "fr".to_string(),
            }),
            tx,
        });

        let mut rooms = self.rooms.lock().unwrap_or_else(|e| e.into_inner());
        let entry = rooms
            .entry(document_id.to_string())
            .or_insert_with(|| room.clone());
        Some(entry.clone())
    }

    pub fn get_active(&self, document_id: &str) -> Option<Arc<DocRoom>> {
        self.rooms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .get(document_id)
            .cloned()
    }

    pub fn notify_title_changed(&self, document_id: &str, title: Option<String>, updated_at: String) {
        if let Some(room) = self.get_active(document_id) {
            let mut inner = room.inner.lock().unwrap_or_else(|e| e.into_inner());
            inner.title = title.clone();
            inner.updated_at = updated_at.clone();
            let _ = room.tx.send(ServerMessage::TitleChanged { title, updated_at });
        }
    }

    pub fn reload_access(&self, db: &Db, document_id: &str) {
        let Some(room) = self.get_active(document_id) else {
            return;
        };
        match access_rights(db, document_id).ok().flatten() {
            Some(new_roles) => {
                let new_public: Option<String> = {
                    let conn = db.lock();
                    conn.query_row(
                        "SELECT public_token FROM documents WHERE id = ?1",
                        rusqlite::params![document_id],
                        |r| r.get(0),
                    )
                    .ok()
                    .flatten()
                };
                let mut inner = room.inner.lock().unwrap_or_else(|e| e.into_inner());
                inner.roles = new_roles;
                inner.public_token = new_public;
                // Signal clients to re-verify access
                let _ = room.tx.send(ServerMessage::AccessChanged { editable: true });
            }
            None => {
                let _ = room.tx.send(ServerMessage::Revoked);
                self.rooms
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(document_id);
            }
        }
    }

    pub fn notify_revoked(&self, document_id: &str) {
        if let Some(room) = self.rooms.lock().unwrap_or_else(|e| e.into_inner()).remove(document_id) {
            let _ = room.tx.send(ServerMessage::Revoked);
        }
    }

    pub fn restore_blocks(&self, db: &Db, document_id: &str, blocks: Vec<Block>) {
        if let Some(room) = self.get_or_open(db, document_id) {
            room.apply_client_blocks("server-restore", blocks, "fr");
            room.flush(db);
        }
    }

    pub fn schedule_cleanup_if_empty(&self, db: Db, document_id: String) {
        let hub = self.clone();
        tokio::spawn(async move {
            tokio::time::sleep(Duration::from_secs(5)).await;
            let should_remove = {
                let rooms = hub.rooms.lock().unwrap_or_else(|e| e.into_inner());
                match rooms.get(&document_id) {
                    Some(room) if room.peer_count() == 0 => {
                        room.flush(&db);
                        let is_empty = room.is_empty();
                        Some(is_empty)
                    }
                    _ => None,
                }
            };
            if let Some(is_empty) = should_remove {
                hub.rooms
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(&document_id);
                if is_empty {
                    let _ = delete_empty_document(&db, &document_id);
                } else {
                    let _ = compact(&db, &document_id);
                }
            }
        });
    }

    /// Spawns a background flusher that persists dirty rooms every ~1 second.
    pub fn spawn_flusher(&self, db: Db) {
        let hub = self.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(1));
            loop {
                interval.tick().await;
                let active: Vec<Arc<DocRoom>> = hub
                    .rooms
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .values()
                    .cloned()
                    .collect();
                for room in active {
                    room.flush(&db);
                }
            }
        });
    }

    pub fn verify_access(
        &self,
        document_id: &str,
        user_id: Option<&str>,
        public_token: Option<&str>,
    ) -> Option<bool> {
        let room = self.get_active(document_id)?;
        let inner = room.inner.lock().unwrap_or_else(|e| e.into_inner());
        if let Some(tok) = public_token {
            return if inner.public_token.as_deref() == Some(tok) {
                Some(false)
            } else {
                None
            };
        }
        let uid = user_id?;
        inner.roles.get(uid).map(|r| r.can(Action::Write))
    }
}

fn visible_peers(peers: &HashMap<String, PresencePeer>, hide_identities: bool) -> Vec<PresencePeer> {
    if hide_identities {
        return Vec::new();
    }
    peers.values().filter(|p| !p.public).cloned().collect()
}

fn peer_color(seed: &str) -> String {
    const PALETTE: [&str; 6] = [
        "#c24115", "#2563eb", "#2c7a56", "#7c3aed", "#b45309", "#be123c",
    ];
    let sum: usize = seed.bytes().fold(0usize, |acc, b| acc.wrapping_add(b as usize));
    PALETTE[sum % PALETTE.len()].to_string()
}
