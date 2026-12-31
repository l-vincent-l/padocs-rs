use rusqlite::params;
use yrs::{Doc, ReadTxn, Transact, Update, Xml, XmlElementPrelim, XmlFragment, updates::decoder::Decode};

use crate::{
    db::{Db, now_iso},
    domain::{accounts, content::FRAGMENT_NAME, files, history},
    tests::{confirmed_user, create_doc, fixture_image, unconfirmed_user, yjs_state_with_paragraph},
};

fn upload_png(db: &Db, owner_id: &str, doc_id: &str) -> files::StoredFile {
    files::upload_image(db, owner_id, Some(doc_id), &fixture_image("plain.png")).unwrap()
}

fn step_append(db: &Db, doc: &Doc, doc_id: &str, f: impl FnOnce(&Doc)) {
    let before = doc.transact().state_vector();
    f(doc);
    let delta = doc.transact().encode_state_as_update_v1(&before);
    let now = now_iso();
    history::append_update(db, doc_id, &delta, &now, &now).unwrap();
}

fn insert_image(db: &Db, doc: &Doc, doc_id: &str, file_id: &str) {
    step_append(db, doc, doc_id, |d| {
        let frag = d.get_or_insert_xml_fragment(FRAGMENT_NAME);
        let mut txn = d.transact_mut();
        let img = frag.push_back(&mut txn, XmlElementPrelim::empty("image"));
        img.insert_attribute(&mut txn, "url", format!("/files/{file_id}"));
    });
}

fn remove_first(db: &Db, doc: &Doc, doc_id: &str) {
    step_append(db, doc, doc_id, |d| {
        let frag = d.get_or_insert_xml_fragment(FRAGMENT_NAME);
        let mut txn = d.transact_mut();
        frag.remove_range(&mut txn, 0, 1);
    });
}

fn merge_all_updates(db: &Db, doc_id: &str) {
    let rows: Vec<(i64, Vec<u8>)> = {
        let conn = db.lock();
        let mut stmt = conn
            .prepare("SELECT id, data FROM document_updates WHERE document_id = ?1 ORDER BY id ASC")
            .unwrap();
        stmt.query_map(params![doc_id], |r| Ok((r.get(0)?, r.get(1)?)))
            .unwrap()
            .collect::<Result<Vec<_>, _>>()
            .unwrap()
    };
    let merged = {
        let ydoc = Doc::new();
        let mut txn = ydoc.transact_mut();
        for (_, raw) in &rows {
            txn.apply_update(Update::decode_v1(raw).unwrap()).unwrap();
        }
        drop(txn);
        ydoc.transact()
            .encode_state_as_update_v1(&yrs::StateVector::default())
    };
    let last_id = rows.last().unwrap().0;
    let conn = db.lock();
    conn.execute(
        "UPDATE document_updates SET data = ?1 WHERE id = ?2",
        params![&merged, last_id],
    )
    .unwrap();
    conn.execute(
        "DELETE FROM document_updates WHERE document_id = ?1 AND id != ?2",
        params![doc_id, last_id],
    )
    .unwrap();
}

// --- Padocs.Files.UnusedTest (9 tests) ---

#[test]
fn unused_keeps_shown_image_and_deletes_unreferenced() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc_row = create_doc(&db, &owner, Some("Notes"));
    let shown = upload_png(&db, &owner.id, &doc_row.id);
    let never = upload_png(&db, &owner.id, &doc_row.id);
    let editor = Doc::new();
    insert_image(&db, &editor, &doc_row.id, &shown.id);

    assert_eq!(files::delete_unused_for_document(&db, &doc_row.id).unwrap(), 1);
    assert!(files::get_readable_file(&db, Some(&owner.id), &shown.id).unwrap().is_some());
    assert!(files::get_readable_file(&db, Some(&owner.id), &never.id).unwrap().is_none());
}

#[test]
fn unused_keeps_removed_image_still_shown_in_older_version() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc_row = create_doc(&db, &owner, Some("Notes"));
    let file = upload_png(&db, &owner.id, &doc_row.id);
    let editor = Doc::new();
    insert_image(&db, &editor, &doc_row.id, &file.id);
    remove_first(&db, &editor, &doc_row.id);

    assert_eq!(files::delete_unused_for_document(&db, &doc_row.id).unwrap(), 0);
    assert!(files::get_readable_file(&db, Some(&owner.id), &file.id).unwrap().is_some());
}

#[test]
fn unused_deletes_image_once_no_version_shows_it_anymore() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc_row = create_doc(&db, &owner, Some("Notes"));
    let file = upload_png(&db, &owner.id, &doc_row.id);
    let editor = Doc::new();
    insert_image(&db, &editor, &doc_row.id, &file.id);
    remove_first(&db, &editor, &doc_row.id);
    merge_all_updates(&db, &doc_row.id);

    assert_eq!(files::delete_unused_for_document(&db, &doc_row.id).unwrap(), 1);
    assert!(files::get_readable_file(&db, Some(&owner.id), &file.id).unwrap().is_none());
}

#[test]
fn unused_keeps_image_while_another_document_mentions_it() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc_row = create_doc(&db, &owner, Some("Notes"));
    let other = create_doc(&db, &owner, Some("Other"));
    let file = upload_png(&db, &owner.id, &doc_row.id);

    let other_editor = Doc::new();
    insert_image(&db, &other_editor, &other.id, &file.id);
    remove_first(&db, &other_editor, &other.id);

    assert_eq!(files::delete_unused_for_document(&db, &doc_row.id).unwrap(), 0);
    assert!(files::get_readable_file(&db, Some(&owner.id), &file.id).unwrap().is_some());
}

#[test]
fn unused_reads_snapshot_of_document_without_updates() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc_row = create_doc(&db, &owner, Some("Notes"));
    let file = upload_png(&db, &owner.id, &doc_row.id);

    let editor = Doc::new();
    {
        let frag = editor.get_or_insert_xml_fragment(FRAGMENT_NAME);
        let mut txn = editor.transact_mut();
        let img = frag.push_back(&mut txn, XmlElementPrelim::empty("image"));
        img.insert_attribute(&mut txn, "url", format!("/files/{}", file.id));
    }
    let snap = editor
        .transact()
        .encode_state_as_update_v1(&yrs::StateVector::default());
    {
        let conn = db.lock();
        conn.execute(
            "UPDATE documents SET snapshot = ?1 WHERE id = ?2",
            params![&snap, &doc_row.id],
        )
        .unwrap();
    }

    assert_eq!(files::delete_unused_for_document(&db, &doc_row.id).unwrap(), 0);
    assert!(files::get_readable_file(&db, Some(&owner.id), &file.id).unwrap().is_some());
}

#[test]
fn unused_finds_link_to_file_in_plain_text() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc_row = create_doc(&db, &owner, Some("Notes"));
    let file = upload_png(&db, &owner.id, &doc_row.id);
    let now = now_iso();
    history::append_update(
        &db,
        &doc_row.id,
        &yjs_state_with_paragraph(&format!("see /files/{}", file.id)),
        &now,
        &now,
    )
    .unwrap();

    assert_eq!(files::delete_unused_for_document(&db, &doc_row.id).unwrap(), 0);
}

#[test]
fn delete_unused_files_checks_stale_documents_once_until_they_change() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc_row = create_doc(&db, &owner, Some("Notes"));
    let file = upload_png(&db, &owner.id, &doc_row.id);

    let now_s = jiff::Timestamp::now().as_second();
    let ts = |delta_hours: i64| jiff::Timestamp::from_second(now_s + delta_hours * 3600).unwrap().to_string();

    {
        let conn = db.lock();
        conn.execute(
            "UPDATE documents SET updated_at = ?1 WHERE id = ?2",
            params![ts(-25), &doc_row.id],
        )
        .unwrap();
    }

    assert_eq!(files::delete_unused_files(&db, &ts(-24)).unwrap(), 1);
    assert!(files::get_readable_file(&db, Some(&owner.id), &file.id).unwrap().is_none());

    // Upload second file without changing updated_at -> already checked, not checked again
    let second = upload_png(&db, &owner.id, &doc_row.id);
    assert_eq!(files::delete_unused_files(&db, &ts(-24)).unwrap(), 0);
    assert!(files::get_readable_file(&db, Some(&owner.id), &second.id).unwrap().is_some());

    // Checked 48h ago, changed 23h ago -> swept when cutoff is 22h ago
    {
        let conn = db.lock();
        conn.execute(
            "UPDATE documents SET files_checked_at = ?1, updated_at = ?2 WHERE id = ?3",
            params![ts(-48), ts(-23), &doc_row.id],
        )
        .unwrap();
    }
    assert_eq!(files::delete_unused_files(&db, &ts(-22)).unwrap(), 1);
    assert!(files::get_readable_file(&db, Some(&owner.id), &second.id).unwrap().is_none());
}

#[test]
fn delete_unused_files_skips_recently_edited_document() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc_row = create_doc(&db, &owner, Some("Notes"));
    let file = upload_png(&db, &owner.id, &doc_row.id);

    let now_s = jiff::Timestamp::now().as_second();
    let before = jiff::Timestamp::from_second(now_s - 24 * 3600).unwrap().to_string();

    assert_eq!(files::delete_unused_files(&db, &before).unwrap(), 0);
    assert!(files::get_readable_file(&db, Some(&owner.id), &file.id).unwrap().is_some());
}

// --- Padocs.Accounts.ConfirmationDeadlineTest (2 tests) ---

#[test]
fn unconfirmed_account_has_7_day_confirmation_deadline() {
    let db = Db::open_in_memory().unwrap();
    let user = unconfirmed_user(&db);
    let deadline = accounts::confirmation_deadline(&user).expect("deadline");
    let inserted: jiff::Timestamp = user.inserted_at.parse().unwrap();

    assert_eq!((deadline.as_second() - inserted.as_second()) / 86_400, 7);
    assert!(!accounts::confirmation_expired(&user, jiff::Timestamp::now()));
    assert!(!accounts::confirmation_expired(
        &user,
        jiff::Timestamp::from_second(deadline.as_second() - 1).unwrap()
    ));
    assert!(accounts::confirmation_expired(&user, deadline));
}

#[test]
fn confirmed_account_has_no_confirmation_deadline() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let far_future = jiff::Timestamp::from_second(jiff::Timestamp::now().as_second() + 30 * 86_400).unwrap();

    assert!(accounts::confirmation_deadline(&user).is_none());
    assert!(!accounts::confirmation_expired(&user, far_future));
}
