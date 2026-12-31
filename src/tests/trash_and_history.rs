use rusqlite::params;
use yrs::{Doc, GetString, ReadTxn, Text, Transact, Update, updates::decoder::Decode};

use crate::{
    db::Db,
    domain::{documents, history, sharing, trash, tree},
    tests::{confirmed_user, create_doc},
};

fn ids(docs: Vec<documents::DocumentSummary>) -> Vec<String> {
    docs.into_iter().map(|d| d.id).collect()
}

#[test]
fn trash_restore_partial_subtree_purge_and_inherited_loss() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let parent = create_doc(&db, &owner, Some("Projet"));
    let child = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    let grandchild = documents::create_sub_document(&db, &owner.id, &child.id).unwrap().unwrap();

    // Editor cannot trash
    let editor = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &parent.id, &editor.email, "editor").unwrap();
    assert_eq!(trash::trash_document(&db, &editor.id, &parent.id), Err("forbidden"));

    // Trash grandchild earlier, then parent later: restoring parent keeps grandchild in trash!
    trash::trash_document(&db, &owner.id, &grandchild.id).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    trash::trash_document(&db, &owner.id, &parent.id).unwrap();

    assert!(documents::get_document(&db, &owner.id, &parent.id).unwrap().is_none());
    assert!(documents::get_document(&db, &editor.id, &child.id).unwrap().is_none());
    // Trash lists only top-level trashed doc (parent), not child deleted along with it
    assert_eq!(ids(trash::list_trash(&db, &owner.id).unwrap()), vec![parent.id.clone()]);
    assert!(trash::list_trash(&db, &editor.id).unwrap().is_empty());

    // Cannot restore child directly while parent is trashed
    assert!(!trash::restore_document(&db, &owner.id, &child.id).unwrap());
    // Restore parent -> child comes back, earlier-trashed grandchild stays in trash
    assert!(trash::restore_document(&db, &owner.id, &parent.id).unwrap());
    assert!(documents::get_document(&db, &owner.id, &parent.id).unwrap().is_some());
    assert!(documents::get_document(&db, &owner.id, &child.id).unwrap().is_some());
    assert!(documents::get_document(&db, &owner.id, &grandchild.id).unwrap().is_none());
    assert_eq!(ids(trash::list_trash(&db, &owner.id).unwrap()), vec![grandchild.id.clone()]);

    // Inherited owner loses trash control if sub-tree moves out to root
    let x = documents::create_sub_document(&db, &editor.id, &parent.id).unwrap().unwrap();
    let c = documents::create_sub_document(&db, &editor.id, &x.id).unwrap().unwrap();
    trash::trash_document(&db, &owner.id, &c.id).unwrap();
    assert!(ids(trash::list_trash(&db, &owner.id).unwrap()).contains(&c.id));
    assert!(ids(trash::list_trash(&db, &editor.id).unwrap()).contains(&c.id));

    tree::move_document(&db, &editor.id, &x.id, None).unwrap();
    assert!(!ids(trash::list_trash(&db, &owner.id).unwrap()).contains(&c.id));
    assert!(!trash::purge_document(&db, &owner.id, &c.id).unwrap());
    assert!(!trash::restore_document(&db, &owner.id, &c.id).unwrap());
    assert!(trash::restore_document(&db, &editor.id, &c.id).unwrap());

    // Purge & empty trash
    trash::trash_document(&db, &owner.id, &parent.id).unwrap();
    assert!(!trash::purge_document(&db, &owner.id, &child.id).unwrap());
    assert!(trash::purge_document(&db, &owner.id, &parent.id).unwrap());
    assert!(trash::list_trash(&db, &owner.id).unwrap().is_empty());
}

#[test]
fn recent_own_and_shared_lists() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let parent = create_doc(&db, &owner, Some("Parent"));
    let child = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    let other = create_doc(&db, &owner, Some("Other"));

    documents::record_visit(&db, &owner.id, &child.id).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    documents::record_visit(&db, &owner.id, &other.id).unwrap();
    std::thread::sleep(std::time::Duration::from_millis(5));
    documents::record_visit(&db, &owner.id, &parent.id).unwrap();

    let (recent, _) = documents::list_documents(&db, &owner.id, "recent", None, 10).unwrap();
    assert_eq!(ids(recent), vec![parent.id.clone(), other.id.clone(), child.id.clone()]);

    let member = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &parent.id, &member.email, "editor").unwrap();
    let theirs = documents::create_sub_document(&db, &member.id, &parent.id).unwrap().unwrap();
    let own = create_doc(&db, &member, Some("Mine"));

    let (mut own_ids, _) = documents::list_documents(&db, &member.id, "own", None, 10).unwrap();
    own_ids.sort_by(|a, b| a.id.cmp(&b.id));
    let mut expected_own = vec![theirs.id, own.id];
    expected_own.sort();
    assert_eq!(ids(own_ids), expected_own);

    let (mut shared_ids, _) = documents::list_documents(&db, &member.id, "shared", None, 10).unwrap();
    shared_ids.sort_by(|a, b| a.id.cmp(&b.id));
    let mut expected_shared = vec![parent.id, child.id];
    expected_shared.sort();
    assert_eq!(ids(shared_ids), expected_shared);
}

#[test]
fn empty_document_auto_deletion_keeps_titled_or_parent_docs() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);

    let empty_doc = create_doc(&db, &owner, None);
    assert!(trash::delete_empty_document(&db, &empty_doc.id).unwrap());
    assert!(documents::get_document(&db, &owner.id, &empty_doc.id).unwrap().is_none());

    let titled = create_doc(&db, &owner, Some("Keep me"));
    assert!(!trash::delete_empty_document(&db, &titled.id).unwrap());
    assert!(documents::get_document(&db, &owner.id, &titled.id).unwrap().is_some());

    let untitled_with_child = create_doc(&db, &owner, None);
    let _child = documents::create_sub_document(&db, &owner.id, &untitled_with_child.id)
        .unwrap()
        .unwrap();
    assert!(!trash::delete_empty_document(&db, &untitled_with_child.id).unwrap());
}

// --- History compaction, thinning & replay tests (port of history_test.exs) ---

fn write_text_delta(source: &Doc, piece: &str) -> Vec<u8> {
    let t = source.get_or_insert_text("t");
    let before = source.transact().state_vector();
    {
        let mut txn = source.transact_mut();
        let len = t.len(&txn);
        t.insert(&mut txn, len, piece);
    }
    source.transact().encode_state_as_update_v1(&before)
}

fn read_text_from_state(state: &[u8]) -> String {
    let d = Doc::new();
    let u = Update::decode_v1(state).unwrap();
    d.transact_mut().apply_update(u).unwrap();
    let t = d.get_or_insert_text("t");
    t.get_string(&d.transact())
}

fn count_updates(db: &Db, doc_id: &str) -> i64 {
    db.lock()
        .query_row(
            "SELECT COUNT(*) FROM document_updates WHERE document_id = ?1",
            params![doc_id],
            |r| r.get(0),
        )
        .unwrap()
}

fn ts_iso(unix_secs: i64) -> String {
    jiff::Timestamp::from_second(unix_secs).unwrap().to_string()
}

#[test]
fn history_compacts_and_thins_minute_hour_and_week_ranges() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let now = jiff::Timestamp::from_second(1_794_312_059).unwrap().as_second(); // 2026-11-10T12:00:59Z

    // 1. Same minute (< 1h ago) merged; next minute kept separate
    let doc1 = create_doc(&db, &owner, Some("Min"));
    let s1 = Doc::new();
    let t_m1_a = ts_iso(now - 110);
    let t_m1_b = ts_iso(now - 100);
    let t_m1_c = ts_iso(now - 90);
    let t_m2 = ts_iso(now - 10);
    history::append_update(&db, &doc1.id, &write_text_delta(&s1, "a"), &t_m1_a, &t_m1_a).unwrap();
    history::append_update(&db, &doc1.id, &write_text_delta(&s1, "b"), &t_m1_b, &t_m1_b).unwrap();
    let id_m1 = history::append_update(&db, &doc1.id, &write_text_delta(&s1, "c"), &t_m1_c, &t_m1_c).unwrap();
    let id_m2 = history::append_update(&db, &doc1.id, &write_text_delta(&s1, "d"), &t_m2, &t_m2).unwrap();

    // Unfolded updates are not thinned yet
    history::thin_at(&db, &doc1.id, now).unwrap();
    assert_eq!(count_updates(&db, &doc1.id), 4);

    // Compact folds and thins into 2 rows
    history::compact_at(&db, &doc1.id, now).unwrap();
    assert_eq!(count_updates(&db, &doc1.id), 2);
    assert_eq!(history::count_uncompacted(&db, &doc1.id).unwrap(), 0);

    let (st1, _) = history::state_at_version(&db, &doc1.id, id_m1).unwrap().unwrap();
    assert_eq!(read_text_from_state(&st1), "abc");
    let (st2, _) = history::state_at_version(&db, &doc1.id, id_m2).unwrap().unwrap();
    assert_eq!(read_text_from_state(&st2), "abcd");

    let vers = history::versions_at(&db, &doc1.id, now).unwrap();
    assert_eq!(vers.len(), 2);
    assert_eq!(vers[0].id, id_m2);
    assert_eq!(vers[1].id, id_m1);

    // 2. Two hours ago: minutes apart merged by the hour
    let doc2 = create_doc(&db, &owner, Some("Hour"));
    let s2 = Doc::new();
    for (piece, ago) in [("a", 7_500), ("b", 7_400), ("c", 7_300)] {
        let t = ts_iso(now - ago);
        history::append_update(&db, &doc2.id, &write_text_delta(&s2, piece), &t, &t).unwrap();
    }
    history::compact_at(&db, &doc2.id, now).unwrap();
    assert_eq!(count_updates(&db, &doc2.id), 1);

    // 3. Two months ago: days apart in same week merged by the week
    let doc3 = create_doc(&db, &owner, Some("Week"));
    let s3 = Doc::new();
    let week = 7 * 86_400;
    let start = ((now - 60 * 86_400).div_euclid(week)) * week;
    for (piece, day) in [("a", 1), ("b", 2), ("c", 3)] {
        let t = ts_iso(start + day * 86_400);
        history::append_update(&db, &doc3.id, &write_text_delta(&s3, piece), &t, &t).unwrap();
    }
    history::compact_at(&db, &doc3.id, now).unwrap();
    assert_eq!(count_updates(&db, &doc3.id), 1);

    // 4. Cross-document update id isolation
    assert!(history::state_at_version(&db, &doc2.id, id_m1).unwrap().is_none());
    assert!(history::state_at_version(&db, &doc1.id, 999_999).unwrap().is_none());
}
