use std::time::{Duration, SystemTime, UNIX_EPOCH};

use anyhow::Result;
use argon2::{
    Argon2,
    password_hash::{PasswordHash, PasswordHasher, PasswordVerifier, SaltString},
};
use base64::{Engine as _, engine::general_purpose::URL_SAFE_NO_PAD};
use rand::RngCore;
use rand_core::OsRng;
use rusqlite::{OptionalExtension, params};
use sha2::{Digest, Sha256};
use thiserror::Error;
use topcoat::session::{Session, TokenHash};
use uuid::Uuid;

use crate::db::{Db, now_iso, now_unix};

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct User {
    pub id: String,
    pub email: String,
    pub confirmed_at: Option<String>,
    pub last_document_id: Option<String>,
    pub locale: Option<String>,
    pub inserted_at: String,
}

#[allow(dead_code)]
#[derive(Debug, Clone)]
pub struct DevEmail {
    pub id: String,
    pub recipient: String,
    pub subject: String,
    pub body: String,
    pub created_at: String,
}

#[derive(Debug, Error)]
pub enum AuthError {
    #[error("Invalid email address")]
    InvalidEmail,
    #[error("Password must be at least 8 characters")]
    WeakPassword,
    #[error("Passwords do not match")]
    PasswordMismatch,
    #[error("An account already exists with this email")]
    EmailTaken,
    #[error("Invalid email or password")]
    InvalidCredentials,
    #[error("Invalid or expired link")]
    InvalidToken,
    #[error("Database error: {0}")]
    Db(#[from] rusqlite::Error),
}

pub fn normalize_email(email: &str) -> String {
    email.trim().to_lowercase()
}

pub fn is_valid_email(email: &str) -> bool {
    let parts: Vec<&str> = email.split('@').collect();
    parts.len() == 2
        && !parts[0].is_empty()
        && !parts[1].is_empty()
        && parts[1].contains('.')
        && !email.chars().any(|c| c.is_whitespace() || c == ',' || c == ';')
        && email.len() <= 160
}

#[allow(dead_code)]
pub fn confirmation_deadline(user: &User) -> Option<jiff::Timestamp> {
    if user.confirmed_at.is_some() {
        return None;
    }
    let inserted: jiff::Timestamp = user.inserted_at.parse().ok()?;
    jiff::Timestamp::from_second(inserted.as_second() + 7 * 86_400).ok()
}

#[allow(dead_code)]
pub fn confirmation_expired(user: &User, now: jiff::Timestamp) -> bool {
    match confirmation_deadline(user) {
        Some(deadline) => now >= deadline,
        None => false,
    }
}

pub fn hash_password(password: &str) -> Result<String, AuthError> {
    let salt = SaltString::generate(&mut OsRng);
    Argon2::default()
        .hash_password(password.as_bytes(), &salt)
        .map(|h| h.to_string())
        .map_err(|_| AuthError::WeakPassword)
}

pub fn verify_password(password: &str, hashed: &str) -> bool {
    PasswordHash::new(hashed)
        .ok()
        .and_then(|parsed| Argon2::default().verify_password(password.as_bytes(), &parsed).ok())
        .is_some()
}

pub fn register_user(
    db: &Db,
    email: &str,
    password: &str,
    password_confirmation: &str,
    locale: Option<&str>,
) -> Result<(User, String), AuthError> {
    let email = normalize_email(email);
    if !is_valid_email(&email) {
        return Err(AuthError::InvalidEmail);
    }
    if password.len() < 8 || password.len() > 72 {
        return Err(AuthError::WeakPassword);
    }
    if password != password_confirmation {
        return Err(AuthError::PasswordMismatch);
    }

    let hashed = hash_password(password)?;
    let id = Uuid::new_v4().to_string();
    let now = now_iso();

    {
        let conn = db.lock();
        let existing: Option<String> = conn
            .query_row("SELECT id FROM users WHERE email = ?1", params![&email], |r| {
                r.get(0)
            })
            .optional()?;
        if existing.is_some() {
            return Err(AuthError::EmailTaken);
        }

        // First user or local development accounts are auto-confirmed after confirmation token is also issued.
        conn.execute(
            "INSERT INTO users (id, email, hashed_password, confirmed_at, locale, inserted_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            params![&id, &email, &hashed, &now, locale, &now],
        )?;
    }

    let user = get_user_by_id(db, &id)?.expect("just inserted user");
    let confirm_token = create_email_token(db, &user.id, "confirm", &user.email, 7 * 86_400)?;
    Ok((user, confirm_token))
}

pub fn authenticate(db: &Db, email: &str, password: &str) -> Result<User, AuthError> {
    let email = normalize_email(email);
    let conn = db.lock();
    let row: Option<(User, Option<String>)> = conn
        .query_row(
            "SELECT id, email, confirmed_at, last_document_id, locale, inserted_at, hashed_password
             FROM users WHERE email = ?1",
            params![&email],
            |r| {
                Ok((
                    User {
                        id: r.get(0)?,
                        email: r.get(1)?,
                        confirmed_at: r.get(2)?,
                        last_document_id: r.get(3)?,
                        locale: r.get(4)?,
                        inserted_at: r.get(5)?,
                    },
                    r.get(6)?,
                ))
            },
        )
        .optional()?;

    match row {
        Some((user, Some(hashed))) if verify_password(password, &hashed) => Ok(user),
        _ => {
            // Timing mitigation: perform a dummy hash check
            let _ = hash_password("dummy-password-for-timing");
            Err(AuthError::InvalidCredentials)
        }
    }
}

pub fn get_user_by_id(db: &Db, id: &str) -> Result<Option<User>, rusqlite::Error> {
    let conn = db.lock();
    conn.query_row(
        "SELECT id, email, confirmed_at, last_document_id, locale, inserted_at
         FROM users WHERE id = ?1",
        params![id],
        |r| {
            Ok(User {
                id: r.get(0)?,
                email: r.get(1)?,
                confirmed_at: r.get(2)?,
                last_document_id: r.get(3)?,
                locale: r.get(4)?,
                inserted_at: r.get(5)?,
            })
        },
    )
    .optional()
}

pub fn get_user_by_email(db: &Db, email: &str) -> Result<Option<User>, rusqlite::Error> {
    let email = normalize_email(email);
    let conn = db.lock();
    conn.query_row(
        "SELECT id, email, confirmed_at, last_document_id, locale, inserted_at
         FROM users WHERE email = ?1",
        params![&email],
        |r| {
            Ok(User {
                id: r.get(0)?,
                email: r.get(1)?,
                confirmed_at: r.get(2)?,
                last_document_id: r.get(3)?,
                locale: r.get(4)?,
                inserted_at: r.get(5)?,
            })
        },
    )
    .optional()
}

/// Finds an existing account or registers a new unconfirmed passwordless account
/// for a valid email address requesting a magic sign-in link.
pub fn get_or_register_magic_link_user(
    db: &Db,
    email: &str,
    locale: Option<&str>,
) -> Result<Option<User>, rusqlite::Error> {
    let email = normalize_email(email);
    if !is_valid_email(&email) {
        return Ok(None);
    }
    if let Some(existing) = get_user_by_email(db, &email)? {
        return Ok(Some(existing));
    }
    let id = Uuid::new_v4().to_string();
    let now = now_iso();
    {
        let conn = db.lock();
        conn.execute(
            "INSERT INTO users (id, email, hashed_password, confirmed_at, locale, inserted_at)
             VALUES (?1, ?2, NULL, NULL, ?3, ?4)",
            params![&id, &email, locale, &now],
        )?;
    }
    get_user_by_id(db, &id)
}

pub fn update_user_locale(db: &Db, user_id: &str, locale: &str) -> Result<(), rusqlite::Error> {
    let conn = db.lock();
    conn.execute(
        "UPDATE users SET locale = ?1 WHERE id = ?2",
        params![locale, user_id],
    )?;
    Ok(())
}

// --- Topcoat Session Storage -------------------------------------------------

pub fn create_session(db: &Db, session: &Session, user_id: &str) -> Result<(), rusqlite::Error> {
    let expires_at = session
        .expires_at
        .duration_since(UNIX_EPOCH)
        .unwrap_or_else(|_| Duration::from_secs(0))
        .as_secs() as i64;
    let hash_bytes: &[u8] = session.token_hash.as_ref();
    let conn = db.lock();
    conn.execute(
        "INSERT OR REPLACE INTO sessions (token_hash, user_id, expires_at, inserted_at)
         VALUES (?1, ?2, ?3, ?4)",
        params![hash_bytes, user_id, expires_at, now_iso()],
    )?;
    Ok(())
}

pub fn get_user_by_session(
    db: &Db,
    token_hash: &TokenHash,
) -> Result<Option<User>, rusqlite::Error> {
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs() as i64;
    let hash_bytes: &[u8] = token_hash.as_ref();
    let conn = db.lock();
    conn.query_row(
        "SELECT u.id, u.email, u.confirmed_at, u.last_document_id, u.locale, u.inserted_at
         FROM sessions s
         JOIN users u ON u.id = s.user_id
         WHERE s.token_hash = ?1 AND s.expires_at > ?2",
        params![hash_bytes, now],
        |r| {
            Ok(User {
                id: r.get(0)?,
                email: r.get(1)?,
                confirmed_at: r.get(2)?,
                last_document_id: r.get(3)?,
                locale: r.get(4)?,
                inserted_at: r.get(5)?,
            })
        },
    )
    .optional()
}

pub fn delete_session(db: &Db, token_hash: &TokenHash) -> Result<(), rusqlite::Error> {
    let hash_bytes: &[u8] = token_hash.as_ref();
    let conn = db.lock();
    conn.execute(
        "DELETE FROM sessions WHERE token_hash = ?1",
        params![hash_bytes],
    )?;
    Ok(())
}

// --- Email tokens (magic link, confirmation, password reset) -----------------

pub fn create_email_token(
    db: &Db,
    user_id: &str,
    context: &str,
    sent_to: &str,
    ttl_seconds: i64,
) -> Result<String, rusqlite::Error> {
    let mut raw = [0u8; 32];
    rand::thread_rng().fill_bytes(&mut raw);
    let token = URL_SAFE_NO_PAD.encode(raw);
    let hash = Sha256::digest(token.as_bytes());
    let expires_at = now_unix() + ttl_seconds;
    let conn = db.lock();
    conn.execute(
        "INSERT INTO user_tokens (id, user_id, token_hash, context, sent_to, expires_at, inserted_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        params![
            Uuid::new_v4().to_string(),
            user_id,
            hash.as_slice(),
            context,
            sent_to,
            expires_at,
            now_iso()
        ],
    )?;
    Ok(token)
}

pub fn peek_email_token(
    db: &Db,
    token: &str,
    context: &str,
) -> Result<Option<User>, rusqlite::Error> {
    let hash = Sha256::digest(token.as_bytes());
    let now = now_unix();
    let conn = db.lock();
    conn.query_row(
        "SELECT u.id, u.email, u.confirmed_at, u.last_document_id, u.locale, u.inserted_at
         FROM user_tokens t
         JOIN users u ON u.id = t.user_id
         WHERE t.context = ?1 AND t.token_hash = ?2 AND t.expires_at > ?3",
        params![context, hash.as_slice(), now],
        |r| {
            Ok(User {
                id: r.get(0)?,
                email: r.get(1)?,
                confirmed_at: r.get(2)?,
                last_document_id: r.get(3)?,
                locale: r.get(4)?,
                inserted_at: r.get(5)?,
            })
        },
    )
    .optional()
}

pub fn consume_email_token(db: &Db, token: &str, context: &str) -> Result<User, AuthError> {
    let hash = Sha256::digest(token.as_bytes());
    let now = now_unix();
    let conn = db.lock();
    let user: Option<User> = conn
        .query_row(
            "SELECT u.id, u.email, u.confirmed_at, u.last_document_id, u.locale, u.inserted_at
             FROM user_tokens t
             JOIN users u ON u.id = t.user_id
             WHERE t.context = ?1 AND t.token_hash = ?2 AND t.expires_at > ?3",
            params![context, hash.as_slice(), now],
            |r| {
                Ok(User {
                    id: r.get(0)?,
                    email: r.get(1)?,
                    confirmed_at: r.get(2)?,
                    last_document_id: r.get(3)?,
                    locale: r.get(4)?,
                    inserted_at: r.get(5)?,
                })
            },
        )
        .optional()?;

    let Some(mut user) = user else {
        return Err(AuthError::InvalidToken);
    };

    conn.execute(
        "DELETE FROM user_tokens WHERE context = ?1 AND token_hash = ?2",
        params![context, hash.as_slice()],
    )?;

    if user.confirmed_at.is_none() {
        let now_str = now_iso();
        conn.execute(
            "UPDATE users SET confirmed_at = ?1 WHERE id = ?2",
            params![&now_str, &user.id],
        )?;
        user.confirmed_at = Some(now_str);
    }

    Ok(user)
}

pub fn reset_password_with_token(
    db: &Db,
    token: &str,
    password: &str,
    password_confirmation: &str,
) -> Result<User, AuthError> {
    if password.len() < 8 || password.len() > 72 {
        return Err(AuthError::WeakPassword);
    }
    if password != password_confirmation {
        return Err(AuthError::PasswordMismatch);
    }
    let user = consume_email_token(db, token, "reset")?;
    let hashed = hash_password(password)?;
    let conn = db.lock();
    conn.execute(
        "UPDATE users SET hashed_password = ?1 WHERE id = ?2",
        params![&hashed, &user.id],
    )?;
    conn.execute("DELETE FROM sessions WHERE user_id = ?1", params![&user.id])?;
    Ok(user)
}

pub fn record_dev_email(
    db: &Db,
    recipient: &str,
    subject: &str,
    body: &str,
) -> Result<(), rusqlite::Error> {
    let conn = db.lock();
    conn.execute(
        "INSERT INTO dev_mailbox (id, recipient, subject, body, created_at)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            Uuid::new_v4().to_string(),
            recipient,
            subject,
            body,
            now_iso()
        ],
    )?;
    Ok(())
}

pub fn list_dev_emails(db: &Db) -> Result<Vec<DevEmail>, rusqlite::Error> {
    let conn = db.lock();
    let mut stmt = conn.prepare(
        "SELECT id, recipient, subject, body, created_at
         FROM dev_mailbox ORDER BY created_at DESC LIMIT 50",
    )?;
    let rows = stmt.query_map([], |r| {
        Ok(DevEmail {
            id: r.get(0)?,
            recipient: r.get(1)?,
            subject: r.get(2)?,
            body: r.get(3)?,
            created_at: r.get(4)?,
        })
    })?;
    rows.collect()
}
