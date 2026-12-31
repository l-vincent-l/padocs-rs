mod archive_and_import;
mod auth_and_locale_http;
mod blocknote_and_export;
mod files_and_blocknote;
mod files_and_export_http;
mod files_unused_and_accounts;
mod http_and_ws;
mod pages_and_collab_http;
mod policy_and_membership;
mod public_link_and_tags;
mod search_and_snippet;
mod sub_document_and_order;
mod trash_and_history;

use std::sync::atomic::{AtomicUsize, Ordering};

use rusqlite::params;
use yrs::{Doc, Transact, XmlElementPrelim, XmlFragment, XmlTextPrelim};

use crate::{
    db::Db,
    domain::{
        accounts::{self, User},
        content::{FRAGMENT_NAME, encode_full_state},
        documents::{self, DocumentSummary},
    },
};

static COUNTER: AtomicUsize = AtomicUsize::new(1);

pub fn unique_email(prefix: &str) -> String {
    let n = COUNTER.fetch_add(1, Ordering::Relaxed);
    format!("{prefix}-{n}@example.com")
}

pub fn confirmed_user(db: &Db) -> User {
    confirmed_user_with_email(db, &unique_email("user"))
}

pub fn confirmed_user_with_email(db: &Db, email: &str) -> User {
    let (user, _) =
        accounts::register_user(db, email, "password123", "password123", Some("fr")).unwrap();
    user
}

pub fn unconfirmed_user(db: &Db) -> User {
    let user = confirmed_user(db);
    let conn = db.lock();
    conn.execute(
        "UPDATE users SET confirmed_at = NULL WHERE id = ?1",
        params![&user.id],
    )
    .unwrap();
    drop(conn);
    accounts::get_user_by_id(db, &user.id).unwrap().unwrap()
}

pub fn create_doc(db: &Db, owner: &User, title: Option<&str>) -> DocumentSummary {
    documents::create_document(db, &owner.id, title, None).unwrap()
}

pub fn fixture_image(name: &str) -> Vec<u8> {
    let path = format!(
        "{}/tests/fixtures/images/{name}",
        env!("CARGO_MANIFEST_DIR")
    );
    std::fs::read(&path).unwrap_or_else(|e| panic!("failed to read fixture {path}: {e}"))
}

pub fn yjs_state_with_paragraph(text: &str) -> Vec<u8> {
    let doc = Doc::new();
    let fragment = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = doc.transact_mut();
        let group = fragment.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let container = group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let para = container.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        para.push_back(&mut txn, XmlTextPrelim::new(text));
    }
    encode_full_state(&doc)
}
