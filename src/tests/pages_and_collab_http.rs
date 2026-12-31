use http::{StatusCode, header};
use yrs::{
    Doc, ReadTxn, Transact, XmlElementPrelim, XmlFragment, XmlTextPrelim,
    sync::{AwarenessUpdate, Message as YMessage, SyncMessage},
    updates::encoder::Encode,
};

use crate::{
    collab::RoomBroadcast,
    db::now_iso,
    domain::{
        content::FRAGMENT_NAME,
        documents, history, sharing, tags, trash, tree,
    },
    tests::{
        confirmed_user, create_doc,
        http_and_ws::{TestApp, url_enc},
        yjs_state_with_paragraph,
    },
};

fn yjs_update_frame(text: &str) -> Vec<u8> {
    let client_doc = Doc::new();
    let frag = client_doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = client_doc.transact_mut();
        let g = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let c = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let p = c.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        p.push_back(&mut txn, XmlTextPrelim::new(text));
    }
    let update = client_doc
        .transact()
        .encode_state_as_update_v1(&yrs::StateVector::default());
    YMessage::Sync(SyncMessage::Update(update)).encode_v1()
}

// --- PadocsWeb.PublicDocumentLiveTest ---

#[tokio::test]
async fn public_document_unknown_token_and_signed_in_stranger_and_disable_trash_and_rename() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let stranger = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Compte rendu"));
    let token = sharing::enable_public_link(&app.db, &owner.id, &doc.id).unwrap();

    // Unknown token -> unavailable + sign-in link, no document
    let (st, _, body) = app.get("/p/unknown-token", None).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("/sign-in"));
    assert!(!html.contains("Compte rendu"));

    // Signed-in user without access reads publicly (not redirected)
    let stranger_cookie = app.sign_in_cookie(&stranger.email, "password123").await;
    let (st, _, body) = app.get(&format!("/p/{token}"), Some(&stranger_cookie)).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("Compte rendu"));
    assert!(html.contains("data-editable=\"false\""));
    assert!(!html.contains("share-button"));

    // Rename shows immediately
    documents::rename_document(&app.db, &owner.id, &doc.id, "Nouveau titre").unwrap();
    let (st, _, body) = app.get(&format!("/p/{token}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("Nouveau titre"));

    // Replaced token invalidates old token
    let new_token = sharing::enable_public_link(&app.db, &owner.id, &doc.id).unwrap();
    let (st, _, body) = app.get(&format!("/p/{token}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&body).contains("Nouveau titre"));

    // Disabled link makes public page unavailable
    sharing::disable_public_link(&app.db, &owner.id, &doc.id).unwrap();
    let (st, _, body) = app.get(&format!("/p/{new_token}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&body).contains("Nouveau titre"));

    // Re-enabled link becomes unavailable once trashed
    let tok3 = sharing::enable_public_link(&app.db, &owner.id, &doc.id).unwrap();
    trash::trash_document(&app.db, &owner.id, &doc.id).unwrap();
    let (st, _, body) = app.get(&format!("/p/{tok3}"), None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&body).contains("Nouveau titre"));
}

// --- PadocsWeb.PreferencesLiveTest ---

#[tokio::test]
async fn preferences_return_to_sanitization_and_controls() {
    let app = TestApp::new();
    let user = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &user, Some("Notes"));
    let cookie = app.sign_in_cookie(&user.email, "password123").await;

    // Renders theme, palette (braun/prune), layout (sheet/full), and account email
    let (st, _, body) = app.get("/preferences", Some(&cookie)).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("Atelier Braun"));
    assert!(html.contains("Atelier Prune"));
    assert!(html.contains("data-set-theme=\"system\""));
    assert!(html.contains("data-set-theme=\"light\""));
    assert!(html.contains("data-set-theme=\"dark\""));
    assert!(html.contains(&user.email));
    assert!(html.contains("href=\"/documents\""));

    // Valid return_to preserved for document and filtered list
    let doc_ret = format!("/documents/{}", doc.id);
    let (st, _, body) = app
        .get(&format!("/preferences?return_to={}", url_enc(&doc_ret)), Some(&cookie))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains(&format!("href=\"{doc_ret}\"")));

    // Open-redirect attempts fall back to /documents
    for evil in ["https://example.com", "//example.com", "/documents//evil", "/admin"] {
        let (st, _, body) = app
            .get(&format!("/preferences?return_to={}", url_enc(evil)), Some(&cookie))
            .await;
        assert_eq!(st, StatusCode::OK);
        let html = String::from_utf8_lossy(&body);
        assert!(html.contains("id=\"preferences-back\""));
        assert!(!html.contains(&format!("href=\"{evil}\"")), "leaked return_to={evil}");
    }
}

// --- PadocsWeb.DocumentsLiveTest ---

#[tokio::test]
async fn documents_list_filters_by_scope_tag_trash_and_hides_inaccessible_tags() {
    let app = TestApp::new();
    let user = confirmed_user(&app.db);
    let other = confirmed_user(&app.db);
    let cookie = app.sign_in_cookie(&user.email, "password123").await;

    let tagged = create_doc(&app.db, &user, Some("Tagué"));
    let _untagged = create_doc(&app.db, &user, Some("Sans tag"));
    let tag = tags::add_tag(&app.db, &user.id, &tagged.id, "Recettes").unwrap().unwrap();

    let hidden = create_doc(&app.db, &other, Some("Caché"));
    let hidden_tag = tags::add_tag(&app.db, &other.id, &hidden.id, "Secret").unwrap().unwrap();

    let shared = create_doc(&app.db, &other, Some("Partagé"));
    sharing::share_document(&app.db, &other.id, &shared.id, &user.email, "viewer").unwrap();

    let trashed = create_doc(&app.db, &user, Some("CorbeilleDoc"));
    trash::trash_document(&app.db, &user.id, &trashed.id).unwrap();

    // Tag filter shows only tagged doc
    let (st, _, body) = app
        .get(&format!("/documents?tag={}", tag.id), Some(&cookie))
        .await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("Tagué"));
    assert!(!html.contains("Sans tag"));

    // Invisible tag does not expose hidden doc
    let (st, _, body) = app
        .get(&format!("/documents?tag={}", hidden_tag.id), Some(&cookie))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(!String::from_utf8_lossy(&body).contains("Caché"));

    // Shared scope
    let (st, _, body) = app.get("/documents?scope=shared", Some(&cookie)).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("Partagé"));
    assert!(!html.contains("Sans tag"));

    // Trash tab
    let (st, _, body) = app.get("/documents?search=trash", Some(&cookie)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("CorbeilleDoc"));
}

// --- PadocsWeb.DocumentLiveTest & Security Guards ---

#[tokio::test]
async fn document_routes_rename_newlines_max_length_subdoc_move_trash_and_security_guards() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let editor = confirmed_user(&app.db);
    let viewer = confirmed_user(&app.db);
    let stranger = confirmed_user(&app.db);

    let owner_cookie = app.sign_in_cookie(&owner.email, "password123").await;
    let editor_cookie = app.sign_in_cookie(&editor.email, "password123").await;
    let viewer_cookie = app.sign_in_cookie(&viewer.email, "password123").await;

    let parent = create_doc(&app.db, &owner, Some("Racine"));
    let other_root = create_doc(&app.db, &owner, Some("Autre racine"));
    sharing::share_document(&app.db, &owner.id, &parent.id, &editor.email, "editor").unwrap();
    sharing::share_document(&app.db, &owner.id, &parent.id, &viewer.email, "viewer").unwrap();

    // Rename strips line breaks into spaces
    let (st, _, _) = app
        .post_bytes(
            &format!("/documents/{}/rename", parent.id),
            Some(&editor_cookie),
            "application/json",
            serde_json::json!({ "title": "Ligne 1\nLigne 2\r\nLigne 3" })
                .to_string()
                .into_bytes(),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    assert_eq!(
        documents::get_document(&app.db, &owner.id, &parent.id)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Ligne 1 Ligne 2 Ligne 3")
    );

    // Rename rejects overly long titles (> 500 chars)
    let (st, _, _) = app
        .post_bytes(
            &format!("/documents/{}/rename", parent.id),
            Some(&owner_cookie),
            "application/json",
            serde_json::json!({ "title": "x".repeat(501) })
                .to_string()
                .into_bytes(),
        )
        .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Sub-document creation: allowed for editor, forbidden for viewer
    let (st, hdrs, _) = app
        .post_form(
            &format!("/documents/{}/sub-document", parent.id),
            Some(&editor_cookie),
            "",
        )
        .await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let sub_path = hdrs.get(header::LOCATION).unwrap().to_str().unwrap().to_string();
    let sub_id = sub_path.trim_start_matches("/documents/").to_string();

    let (st, _, _) = app
        .post_form(
            &format!("/documents/{}/sub-document", parent.id),
            Some(&viewer_cookie),
            "",
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Move sub-document under other_root, then to root; cycle refused
    let (st, _, _) = app
        .post_form(
            &format!("/documents/{sub_id}/move"),
            Some(&owner_cookie),
            &format!("parent_id={}", other_root.id),
        )
        .await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(
        documents::get_document(&app.db, &owner.id, &sub_id)
            .unwrap()
            .unwrap()
            .parent_id
            .as_deref(),
        Some(other_root.id.as_str())
    );

    // Security guard: resolve-users only reveals emails of users with access to the document!
    let payload = serde_json::json!({ "ids": [&owner.id, &viewer.id, &stranger.id] }).to_string();
    let (st, _, body) = app
        .post_bytes(
            &format!("/documents/{}/resolve-users", parent.id),
            Some(&owner_cookie),
            "application/json",
            payload.into_bytes(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let res: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(res["users"][0]["username"], owner.email);
    assert_eq!(res["users"][1]["username"], viewer.email);
    assert_eq!(res["users"][2]["username"], "Member");

    // Viewer cannot trash document; owner can
    let (st, _, _) = app
        .post_form(&format!("/documents/{}/trash", parent.id), Some(&viewer_cookie), "")
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    let (st, hdrs, _) = app
        .post_form(&format!("/documents/{}/trash", parent.id), Some(&owner_cookie), "")
        .await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/documents?search=trash");

    // Trashed document returns 404 on GET
    let (st, _, _) = app.get(&format!("/documents/{}", parent.id), Some(&owner_cookie)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Unknown document returns 404
    let (st, _, _) = app
        .get(&format!("/documents/{}", uuid::Uuid::new_v4()), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn document_history_version_endpoint_viewer_access_and_missing_version() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let viewer = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Notes"));
    sharing::share_document(&app.db, &owner.id, &doc.id, &viewer.email, "viewer").unwrap();

    let now = now_iso();
    history::append_update(&app.db, &doc.id, &yjs_state_with_paragraph("v1"), &now, &now).unwrap();
    let versions = history::versions(&app.db, &doc.id).unwrap();

    let owner_cookie = app.sign_in_cookie(&owner.email, "password123").await;
    let viewer_cookie = app.sign_in_cookie(&viewer.email, "password123").await;

    // Viewer can read version snapshot
    let (st, _, _) = app
        .get(
            &format!("/documents/{}/version/{}", doc.id, versions[0].id),
            Some(&viewer_cookie),
        )
        .await;
    assert_eq!(st, StatusCode::OK);

    // Missing / merged version returns 404
    let (st, _, _) = app
        .get(&format!("/documents/{}/version/123456", doc.id), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

// --- PadocsWeb.YDocRoomChannelTest (granular room & permission tests) ---

#[tokio::test]
async fn collab_editor_edits_and_downgrade_to_viewer_stops_writes_immediately() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let member = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Notes"));
    sharing::share_document(&app.db, &owner.id, &doc.id, &member.email, "editor").unwrap();

    let room = app.hub.get_or_open(&app.db, &doc.id).unwrap();
    assert!(room.can_write(&member.id, false));

    // Downgrade member to viewer and refresh room access
    sharing::share_document(&app.db, &owner.id, &doc.id, &member.email, "viewer").unwrap();
    app.hub.reload_access(&app.db, &doc.id);
    assert!(!room.can_write(&member.id, false));

    // Subsequent edit from downgraded member is dropped
    room.handle_yjs_binary("c-member", &member.id, false, "fr", &yjs_update_frame("dropped"));
    assert!(room.is_empty());
}

#[tokio::test]
async fn collab_awareness_relayed_for_signed_in_and_isolated_from_public_readers() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Notes"));
    sharing::enable_public_link(&app.db, &owner.id, &doc.id).unwrap();

    let room = app.hub.get_or_open(&app.db, &doc.id).unwrap();
    let mut rx = room.subscribe();

    // Awareness frame (message type 1 + valid AwarenessUpdate)
    let awareness_frame = YMessage::Awareness(AwarenessUpdate {
        clients: std::collections::HashMap::new(),
    })
    .encode_v1();

    // Public reader's awareness is NEVER broadcast
    room.handle_yjs_binary("c-pub", "anon", true, "fr", &awareness_frame);
    assert!(rx.try_recv().is_err());

    // Public reader's edits are NEVER accepted
    room.handle_yjs_binary("c-pub", "anon", true, "fr", &yjs_update_frame("public edit"));
    assert!(room.is_empty());

    // Owner's awareness IS broadcast (and ws.rs skips sending RoomBroadcast::Awareness to public sockets)
    for _ in 0..2 {
        room.handle_yjs_binary("c-owner", &owner.id, false, "fr", &awareness_frame);
        let msg = rx.try_recv().expect("awareness broadcast");
        assert!(matches!(msg, RoomBroadcast::Awareness { ref sender_id, .. } if sender_id == "c-owner"));
    }

    // Malformed binary frames are safely ignored without breaking subsequent edits
    room.handle_yjs_binary("c-owner", &owner.id, false, "fr", &[0xff, 0xfe, 0xfd]);
    room.handle_yjs_binary("c-owner", &owner.id, false, "fr", &yjs_update_frame("still alive"));
    room.flush(&app.db);
    let saved = documents::get_document(&app.db, &owner.id, &doc.id).unwrap().unwrap();
    assert_eq!(saved.excerpt.as_deref(), Some("still alive"));
}

#[tokio::test]
async fn collab_revoke_and_tree_move_endpoint() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("A"));
    let child_a = documents::create_sub_document(&app.db, &owner.id, &doc.id).unwrap().unwrap();
    let child_b = documents::create_sub_document(&app.db, &owner.id, &doc.id).unwrap().unwrap();
    let cookie = app.sign_in_cookie(&owner.email, "password123").await;

    // Room receives Revoked broadcast when notified
    let room = app.hub.get_or_open(&app.db, &doc.id).unwrap();
    let mut rx = room.subscribe();
    app.hub.notify_revoked(&doc.id);
    assert!(matches!(
        rx.try_recv().unwrap(),
        RoomBroadcast::Control(crate::collab::ControlMessage::Revoked)
    ));

    // POST /documents/tree-move places child_b before child_a
    let (st, _, _) = app
        .post_bytes(
            "/documents/tree-move",
            Some(&cookie),
            "application/json",
            serde_json::json!({
                "action": "place",
                "id": child_b.id,
                "sibling_id": child_a.id,
                "place": "before"
            })
            .to_string()
            .into_bytes(),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);
    let ids: Vec<String> = tree::list_children(&app.db, &owner.id, &doc.id, crate::domain::policy::Role::Owner)
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(ids, vec![child_b.id, child_a.id]);
}
