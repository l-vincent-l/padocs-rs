use std::{
    collections::HashMap,
    sync::{Arc, Mutex},
    time::Duration,
};

use serde::{Deserialize, Serialize};
use tokio::sync::broadcast;
use yrs::{
    Doc, ReadTxn, StateVector, Transact, Update, merge_updates_v1,
    sync::{Message as YMessage, SyncMessage},
    updates::{decoder::Decode, encoder::Encode},
};

use crate::{
    db::{Db, now_iso},
    domain::{
        content::{
            Block, blocks_is_empty, blocks_to_excerpt, blocks_to_plain_text, read_blocks,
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
    pub public: bool,
}

#[derive(Debug, Clone, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum ControlMessage {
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

/// Broadcast events inside a document room (binary Yjs frames + lightweight JSON control frames).
#[derive(Debug, Clone)]
pub enum RoomBroadcast {
    /// Standard binary `y-protocols/sync` Update frame (sender_id skipped by receiver).
    YjsUpdate { sender_id: String, payload: Vec<u8> },
    /// Standard binary `y-protocols/awareness` frame (never sent to public readers).
    Awareness { sender_id: String, payload: Vec<u8> },
    /// Lightweight JSON control message.
    Control(ControlMessage),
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
    tx: broadcast::Sender<RoomBroadcast>,
}

impl DocRoom {
    pub fn subscribe(&self) -> broadcast::Receiver<RoomBroadcast> {
        self.tx.subscribe()
    }

    pub fn join(
        &self,
        client_id: String,
        user_id: String,
        label: String,
        public: bool,
    ) -> ControlMessage {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let color = peer_color(&user_id);
        inner.peers.insert(
            client_id,
            PresencePeer {
                client_id: String::new(),
                user_id,
                label,
                color,
                public,
            },
        );
        let peers = visible_peers(&inner.peers, false);
        let _ = self
            .tx
            .send(RoomBroadcast::Control(ControlMessage::Presence {
                peers: peers.clone(),
            }));
        ControlMessage::Presence {
            peers: visible_peers(&inner.peers, public),
        }
    }

    pub fn leave(&self, client_id: &str) -> usize {
        let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner.peers.remove(client_id);
        let remaining = inner.peers.len();
        let _ = self
            .tx
            .send(RoomBroadcast::Control(ControlMessage::Presence {
                peers: visible_peers(&inner.peers, false),
            }));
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

    /// Processes an incoming binary `y-protocols` message from `client_id`.
    /// Returns any direct binary reply frames to send back to this socket.
    pub fn handle_yjs_binary(
        &self,
        client_id: &str,
        user_id: &str,
        public: bool,
        locale: &str,
        bytes: &[u8],
    ) -> Vec<Vec<u8>> {
        let Ok(msg) = YMessage::decode_v1(bytes) else {
            return Vec::new();
        };

        match msg {
            YMessage::Sync(SyncMessage::SyncStep1(client_sv)) => {
                let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                let txn = inner.doc.transact();
                let diff = txn.encode_state_as_update_v1(&client_sv);
                let server_sv = txn.state_vector();
                let step2 = YMessage::Sync(SyncMessage::SyncStep2(diff)).encode_v1();
                let step1 = YMessage::Sync(SyncMessage::SyncStep1(server_sv)).encode_v1();
                vec![step2, step1]
            }
            YMessage::Sync(SyncMessage::SyncStep2(update_bytes))
            | YMessage::Sync(SyncMessage::Update(update_bytes)) => {
                if !self.can_write(user_id, public) {
                    return Vec::new();
                }
                if update_bytes.is_empty() {
                    return Vec::new();
                }
                let Ok(decoded) = Update::decode_v1(&update_bytes) else {
                    return Vec::new();
                };
                {
                    let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
                    let mut txn = inner.doc.transact_mut();
                    let _ = txn.apply_update(decoded);
                    drop(txn);

                    let now = now_iso();
                    if inner.pending_started_at.is_none() {
                        inner.pending_started_at = Some(now.clone());
                    }
                    inner.pending_updates.push(update_bytes.clone());
                    inner.updated_at = now;
                    inner.locale = locale.to_string();
                }
                let broadcast_payload = YMessage::Sync(SyncMessage::Update(update_bytes)).encode_v1();
                let _ = self.tx.send(RoomBroadcast::YjsUpdate {
                    sender_id: client_id.to_string(),
                    payload: broadcast_payload,
                });
                Vec::new()
            }
            YMessage::Awareness(_) => {
                if !public {
                    let _ = self.tx.send(RoomBroadcast::Awareness {
                        sender_id: client_id.to_string(),
                        payload: bytes.to_vec(),
                    });
                }
                Vec::new()
            }
            _ => Vec::new(),
        }
    }

    /// Initial server SyncStep1 frame to kick off sync upon connect.
    pub fn encode_sync_step1(&self) -> Vec<u8> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let sv = inner.doc.transact().state_vector();
        YMessage::Sync(SyncMessage::SyncStep1(sv)).encode_v1()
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
            merge_updates_v1(&slices)
                .unwrap_or_else(|_| pending.last().cloned().unwrap_or_default())
        };

        let ended_at = now_iso();
        if append_update(db, &self.document_id, &merged, &started_at, &ended_at).is_err() {
            return;
        }

        let excerpt = blocks_to_excerpt(&blocks);
        let plain = blocks_to_plain_text(&blocks);
        let dated = now_dated_title(&locale);
        if let Ok(Some((title, updated_at))) = save_excerpt_and_auto_title(
            db,
            &self.document_id,
            excerpt.as_deref(),
            &plain,
            &ended_at,
            &dated,
        ) {
            let mut inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            let title_changed = inner.title != title;
            inner.title = title.clone();
            inner.updated_at = updated_at.clone();
            if title_changed {
                let _ = self
                    .tx
                    .send(RoomBroadcast::Control(ControlMessage::TitleChanged {
                        title,
                        updated_at,
                    }));
            }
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
    pub fn current_state_v1(&self) -> Vec<u8> {
        let inner = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        inner
            .doc
            .transact()
            .encode_state_as_update_v1(&StateVector::default())
    }
}

/// Global registry of active document rooms (one room per open document).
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

        let (tx, _) = broadcast::channel(256);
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
            let _ = room
                .tx
                .send(RoomBroadcast::Control(ControlMessage::TitleChanged {
                    title,
                    updated_at,
                }));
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
                let _ = room
                    .tx
                    .send(RoomBroadcast::Control(ControlMessage::AccessChanged {
                        editable: true,
                    }));
            }
            None => {
                let _ = room
                    .tx
                    .send(RoomBroadcast::Control(ControlMessage::Revoked));
                self.rooms
                    .lock()
                    .unwrap_or_else(|e| e.into_inner())
                    .remove(document_id);
            }
        }
    }

    pub fn notify_revoked(&self, document_id: &str) {
        if let Some(room) = self
            .rooms
            .lock()
            .unwrap_or_else(|e| e.into_inner())
            .remove(document_id)
        {
            let _ = room
                .tx
                .send(RoomBroadcast::Control(ControlMessage::Revoked));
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
                        Some(room.is_empty())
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
