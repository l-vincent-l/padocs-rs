use std::{
    path::{Path, PathBuf},
    sync::{Arc, Mutex, MutexGuard},
};

use anyhow::{Context, Result};
use rusqlite::Connection;

/// Shared SQLite database handle (single file, WAL mode, FTS5 enabled).
#[derive(Clone)]
pub struct Db {
    conn: Arc<Mutex<Connection>>,
    data_dir: PathBuf,
}

impl Db {
    pub fn open(data_dir: impl AsRef<Path>) -> Result<Self> {
        let data_dir = data_dir.as_ref().to_path_buf();
        std::fs::create_dir_all(&data_dir)
            .with_context(|| format!("creating data dir {}", data_dir.display()))?;
        std::fs::create_dir_all(data_dir.join("files"))?;
        let db_path = data_dir.join("padocs.db");
        let conn = Connection::open(&db_path)
            .with_context(|| format!("opening SQLite database at {}", db_path.display()))?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            data_dir,
        };
        db.configure_and_migrate()?;
        Ok(db)
    }

    #[cfg(test)]
    pub fn open_in_memory() -> Result<Self> {
        let temp = std::env::temp_dir().join(format!("padocs-test-{}", uuid::Uuid::new_v4()));
        std::fs::create_dir_all(temp.join("files"))?;
        let conn = Connection::open_in_memory()?;
        let db = Self {
            conn: Arc::new(Mutex::new(conn)),
            data_dir: temp,
        };
        db.configure_and_migrate()?;
        Ok(db)
    }

    #[allow(dead_code)]
    pub fn data_dir(&self) -> &Path {
        &self.data_dir
    }

    pub fn files_dir(&self) -> PathBuf {
        self.data_dir.join("files")
    }

    pub fn lock(&self) -> MutexGuard<'_, Connection> {
        self.conn.lock().unwrap_or_else(|e| e.into_inner())
    }

    fn configure_and_migrate(&self) -> Result<()> {
        let conn = self.lock();
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA foreign_keys = ON;
            PRAGMA busy_timeout = 5000;
            PRAGMA synchronous = NORMAL;

            CREATE TABLE IF NOT EXISTS users (
                id TEXT PRIMARY KEY,
                email TEXT NOT NULL UNIQUE COLLATE NOCASE,
                hashed_password TEXT,
                confirmed_at TEXT,
                last_document_id TEXT,
                locale TEXT,
                inserted_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS sessions (
                token_hash BLOB PRIMARY KEY,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                expires_at INTEGER NOT NULL,
                inserted_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_sessions_user ON sessions(user_id);

            CREATE TABLE IF NOT EXISTS user_tokens (
                id TEXT PRIMARY KEY,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                token_hash BLOB NOT NULL,
                context TEXT NOT NULL,
                sent_to TEXT,
                expires_at INTEGER NOT NULL,
                inserted_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_user_tokens_ctx_hash
                ON user_tokens(context, token_hash);

            CREATE TABLE IF NOT EXISTS documents (
                id TEXT PRIMARY KEY,
                owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                parent_id TEXT REFERENCES documents(id) ON DELETE CASCADE,
                title TEXT,
                snapshot BLOB,
                snapshot_update_id INTEGER NOT NULL DEFAULT 0,
                excerpt TEXT,
                position INTEGER,
                public_token TEXT UNIQUE,
                deleted_at TEXT,
                deleted_by_id TEXT REFERENCES users(id) ON DELETE SET NULL,
                files_checked_at TEXT,
                inserted_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_documents_owner ON documents(owner_id);
            CREATE INDEX IF NOT EXISTS idx_documents_parent ON documents(parent_id);
            CREATE INDEX IF NOT EXISTS idx_documents_updated ON documents(updated_at DESC);

            CREATE TABLE IF NOT EXISTS document_updates (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                data BLOB NOT NULL,
                started_at TEXT NOT NULL,
                ended_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_document_updates_doc_id
                ON document_updates(document_id, id);

            CREATE TABLE IF NOT EXISTS memberships (
                id TEXT PRIMARY KEY,
                document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                role TEXT NOT NULL CHECK (role IN ('editor', 'viewer')),
                inserted_at TEXT NOT NULL
            );
            CREATE UNIQUE INDEX IF NOT EXISTS idx_memberships_doc_user
                ON memberships(document_id, user_id);
            CREATE INDEX IF NOT EXISTS idx_memberships_user ON memberships(user_id);

            CREATE TABLE IF NOT EXISTS tags (
                id TEXT PRIMARY KEY,
                label TEXT NOT NULL,
                key TEXT NOT NULL UNIQUE,
                color TEXT NOT NULL,
                inserted_at TEXT NOT NULL,
                updated_at TEXT NOT NULL
            );

            CREATE TABLE IF NOT EXISTS documents_tags (
                document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
                inserted_at TEXT NOT NULL,
                PRIMARY KEY (document_id, tag_id)
            );
            CREATE INDEX IF NOT EXISTS idx_documents_tags_tag ON documents_tags(tag_id);

            CREATE TABLE IF NOT EXISTS tag_searches (
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                tag_id TEXT NOT NULL REFERENCES tags(id) ON DELETE CASCADE,
                count INTEGER NOT NULL DEFAULT 1,
                searched_at TEXT NOT NULL,
                PRIMARY KEY (user_id, tag_id)
            );

            CREATE TABLE IF NOT EXISTS document_visits (
                user_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                document_id TEXT NOT NULL REFERENCES documents(id) ON DELETE CASCADE,
                opened_at TEXT NOT NULL,
                PRIMARY KEY (user_id, document_id)
            );
            CREATE INDEX IF NOT EXISTS idx_document_visits_user_opened
                ON document_visits(user_id, opened_at DESC);

            CREATE TABLE IF NOT EXISTS files (
                id TEXT PRIMARY KEY,
                document_id TEXT REFERENCES documents(id) ON DELETE CASCADE,
                owner_id TEXT NOT NULL REFERENCES users(id) ON DELETE CASCADE,
                content_type TEXT NOT NULL,
                size INTEGER NOT NULL,
                inserted_at TEXT NOT NULL
            );
            CREATE INDEX IF NOT EXISTS idx_files_document ON files(document_id);

            CREATE TABLE IF NOT EXISTS search_documents (
                id INTEGER PRIMARY KEY AUTOINCREMENT,
                document_id TEXT NOT NULL UNIQUE REFERENCES documents(id) ON DELETE CASCADE,
                text TEXT NOT NULL,
                indexed_at TEXT NOT NULL
            );

            CREATE VIRTUAL TABLE IF NOT EXISTS search_index
                USING fts5(title, body);

            CREATE TABLE IF NOT EXISTS dev_mailbox (
                id TEXT PRIMARY KEY,
                recipient TEXT NOT NULL,
                subject TEXT NOT NULL,
                body TEXT NOT NULL,
                created_at TEXT NOT NULL
            );
            ",
        )?;
        let _ = conn.execute("ALTER TABLE documents ADD COLUMN files_checked_at TEXT", []);
        Ok(())
    }
}

pub fn now_iso() -> String {
    jiff::Timestamp::now().to_string()
}

pub fn now_unix() -> i64 {
    jiff::Timestamp::now().as_second()
}
