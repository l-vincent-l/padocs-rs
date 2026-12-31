use crate::{
    db::Db,
    domain::{
        documents,
        policy::Role,
        sharing, tags, trash,
    },
    tests::{confirmed_user, create_doc},
};

#[test]
fn public_link_lifecycle_permissions_and_trash() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc = create_doc(&db, &owner, Some("Notes"));

    // No public link initially
    assert_eq!(sharing::public_link_token(&db, &owner.id, &doc.id).unwrap(), None);

    // Enable link
    let token = sharing::enable_public_link(&db, &owner.id, &doc.id).unwrap();
    assert!(token.len() >= 24);
    assert_eq!(
        sharing::public_link_token(&db, &owner.id, &doc.id).unwrap().as_deref(),
        Some(token.as_str())
    );

    let pub_doc = sharing::get_public_document(&db, &token).unwrap().unwrap();
    assert_eq!(pub_doc.id, doc.id);
    assert_eq!(pub_doc.title.as_deref(), Some("Notes"));
    assert_eq!(pub_doc.role, Role::Viewer);
    assert!(pub_doc.public_token.is_none()); // secret is not leaked back

    // Regenerating replaces old token
    let new_token = sharing::enable_public_link(&db, &owner.id, &doc.id).unwrap();
    assert_ne!(token, new_token);
    assert!(sharing::get_public_document(&db, &token).unwrap().is_none());
    assert!(sharing::get_public_document(&db, &new_token).unwrap().is_some());

    // Only owners may manage or view public link
    let editor = confirmed_user(&db);
    let viewer = confirmed_user(&db);
    let stranger = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &doc.id, &editor.email, "editor").unwrap();
    sharing::share_document(&db, &owner.id, &doc.id, &viewer.email, "viewer").unwrap();
    for u in [&editor, &viewer, &stranger] {
        assert_eq!(sharing::enable_public_link(&db, &u.id, &doc.id), Err("forbidden"));
        assert_eq!(sharing::disable_public_link(&db, &u.id, &doc.id), Err("forbidden"));
        assert_eq!(sharing::public_link_token(&db, &u.id, &doc.id), Err("forbidden"));
    }

    // Trashed document is inaccessible via public link, restored brings it back
    trash::trash_document(&db, &owner.id, &doc.id).unwrap();
    assert!(sharing::get_public_document(&db, &new_token).unwrap().is_none());
    trash::restore_document(&db, &owner.id, &doc.id).unwrap();
    assert!(sharing::get_public_document(&db, &new_token).unwrap().is_some());

    // Disabling revokes access
    sharing::disable_public_link(&db, &owner.id, &doc.id).unwrap();
    assert!(sharing::get_public_document(&db, &new_token).unwrap().is_none());
    assert!(sharing::get_public_document(&db, "").unwrap().is_none());
    assert!(sharing::get_public_document(&db, "unknown").unwrap().is_none());
}

#[test]
fn tags_crud_case_insensitivity_visibility_search_and_top_tags() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc = create_doc(&db, &owner, Some("Notes"));
    let other = create_doc(&db, &owner, Some("Other"));

    // Add + trim + reuse case-insensitively
    let t1 = tags::add_tag(&db, &owner.id, &doc.id, "  Urgent ").unwrap().unwrap();
    assert_eq!(t1.label, "Urgent");
    assert_eq!(t1.key, "urgent");

    let t2 = tags::add_tag(&db, &owner.id, &other.id, "urgent").unwrap().unwrap();
    let t3 = tags::add_tag(&db, &owner.id, &other.id, "URGENT").unwrap().unwrap();
    assert_eq!(t1.id, t2.id);
    assert_eq!(t1.id, t3.id);

    // Blank refused
    assert!(tags::add_tag(&db, &owner.id, &doc.id, "   ").unwrap().is_none());

    // Editor allowed, viewer/stranger refused
    let editor = confirmed_user(&db);
    let viewer = confirmed_user(&db);
    let stranger = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &doc.id, &editor.email, "editor").unwrap();
    sharing::share_document(&db, &owner.id, &doc.id, &viewer.email, "viewer").unwrap();
    assert!(tags::add_tag(&db, &editor.id, &doc.id, "Edited").unwrap().is_some());
    assert!(tags::add_tag(&db, &viewer.id, &doc.id, "Viewed").unwrap().is_none());
    assert!(tags::add_tag(&db, &stranger.id, &doc.id, "Nope").unwrap().is_none());

    // Remove tag: kept while another doc carries it, deleted when last removed
    assert!(!tags::remove_tag(&db, &viewer.id, &doc.id, &t1.id).unwrap());
    assert!(tags::remove_tag(&db, &owner.id, &doc.id, &t1.id).unwrap());
    assert!(tags::get_tag_by_id(&db, &t1.id).unwrap().is_some());
    assert!(tags::remove_tag(&db, &owner.id, &other.id, &t1.id).unwrap());
    assert!(tags::get_tag_by_id(&db, &t1.id).unwrap().is_none());

    // Visible tags & search_tags (including literal `%`)
    let user = confirmed_user(&db);
    let shared = create_doc(&db, &owner, Some("Shared"));
    sharing::share_document(&db, &owner.id, &shared.id, &user.email, "viewer").unwrap();
    tags::add_tag(&db, &owner.id, &doc.id, "Recettes secrètes").unwrap();
    tags::add_tag(&db, &owner.id, &shared.id, "Recettes").unwrap();
    tags::add_tag(&db, &owner.id, &shared.id, "Récréation").unwrap();
    tags::add_tag(&db, &owner.id, &shared.id, "100%").unwrap();

    let found_rec: Vec<String> = tags::search_tags(&db, &user.id, " REC ")
        .unwrap()
        .into_iter()
        .map(|t| t.label)
        .collect();
    assert_eq!(found_rec, vec!["Recettes"]);

    let found_pct: Vec<String> = tags::search_tags(&db, &user.id, "%")
        .unwrap()
        .into_iter()
        .map(|t| t.label)
        .collect();
    assert_eq!(found_pct, vec!["100%"]);

    // Top tags: most searched first (per user), then most used, then alphabetical
    let u2 = confirmed_user(&db);
    let d1 = create_doc(&db, &u2, Some("D1"));
    let d2 = create_doc(&db, &u2, Some("D2"));
    let bleu = tags::add_tag(&db, &u2.id, &d1.id, "Bleu").unwrap().unwrap();
    let _arbre = tags::add_tag(&db, &u2.id, &d1.id, "Arbre").unwrap().unwrap();
    let ciel = tags::add_tag(&db, &u2.id, &d1.id, "Ciel").unwrap().unwrap();
    let _dune = tags::add_tag(&db, &u2.id, &d1.id, "Dune").unwrap().unwrap();
    tags::add_tag(&db, &u2.id, &d2.id, "Dune").unwrap();
    tags::add_tag(&db, &u2.id, &d2.id, "Ciel").unwrap();

    tags::record_tag_search(&db, &u2.id, &bleu.id).unwrap();
    tags::record_tag_search(&db, &u2.id, &bleu.id).unwrap();
    tags::record_tag_search(&db, &u2.id, &ciel.id).unwrap();

    let top: Vec<String> = tags::top_tags(&db, &u2.id, 10)
        .unwrap()
        .into_iter()
        .map(|t| t.label)
        .collect();
    assert_eq!(top, vec!["Bleu", "Ciel", "Dune", "Arbre"]);

    // Only counts that user's own searches
    let u3 = confirmed_user(&db);
    sharing::share_document(&db, &u2.id, &d1.id, &u3.email, "viewer").unwrap();
    let u3_top: Vec<String> = tags::top_tags(&db, &u3.id, 10)
        .unwrap()
        .into_iter()
        .map(|t| t.label)
        .collect();
    assert_eq!(u3_top, vec!["Arbre", "Bleu", "Ciel", "Dune"]);

    // Tagged document listing
    let (tagged_docs, _) = documents::list_documents(&db, &u2.id, "recent", Some(&ciel.id), 50).unwrap();
    assert_eq!(tagged_docs.len(), 2);
}
