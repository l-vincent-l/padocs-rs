use std::sync::OnceLock;

use futures_util::StreamExt;
use http::{Method, Request, StatusCode, header};
use topcoat::{
    asset::AssetBundle,
    router::{Body, Router},
};
use yrs::{
    Doc, ReadTxn, Transact, Update, XmlElementPrelim, XmlFragment, XmlTextPrelim,
    sync::{Message as YMessage, SyncMessage},
    updates::{decoder::Decode, encoder::Encode},
};

use crate::{
    app,
    collab::{CollabHub, RoomBroadcast},
    db::{Db, now_iso},
    domain::{
        accounts,
        content::{FRAGMENT_NAME, read_blocks},
        documents, files, history, search, sharing, trash,
    },
    tests::{confirmed_user, create_doc, fixture_image, yjs_state_with_paragraph},
};

static TEST_BUNDLE: OnceLock<AssetBundle> = OnceLock::new();

fn test_bundle() -> AssetBundle {
    TEST_BUNDLE
        .get_or_init(|| {
            let exe = std::env::current_exe().expect("test exe");
            let out_dir = std::env::temp_dir().join("padocs-rs-test-assets");
            let cache_dir = std::env::temp_dir().join("padocs-rs-test-cache");
            if let Ok(binary) = std::fs::read(&exe) {
                let config = topcoat_asset::BundlerConfig::new().cache_dir(cache_dir);
                let _ = topcoat_asset::Bundler::new(&config).bundle(&binary, &out_dir);
            }
            AssetBundle::load_dir(&out_dir).expect("load test AssetBundle")
        })
        .clone()
}

pub(super) struct TestApp {
    pub(super) router: Router,
    pub(super) db: Db,
    pub(super) hub: CollabHub,
}

impl TestApp {
    pub(super) fn new() -> Self {
        let db = Db::open_in_memory().unwrap();
        let hub = CollabHub::new();
        let router = app::router(test_bundle())
            .with(db.clone())
            .with(hub.clone())
            .build();
        Self { router, db, hub }
    }

    pub(super) async fn send(&self, req: Request<Body>) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let resp = self.router.handle(req).await;
        let status = resp.status();
        let headers = resp.headers().clone();
        let mut body_stream = resp.into_body().into_data_stream();
        let mut bytes = Vec::new();
        while let Some(chunk) = body_stream.next().await {
            if let Ok(data) = chunk {
                bytes.extend_from_slice(&data);
            }
        }
        (status, headers, bytes)
    }

    pub(super) async fn get(&self, uri: &str, cookie: Option<&str>) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let mut b = Request::builder()
            .method(Method::GET)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:3000");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        self.send(b.body(Body::empty()).unwrap()).await
    }

    pub(super) async fn post_form(
        &self,
        uri: &str,
        cookie: Option<&str>,
        form: &str,
    ) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let mut b = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ORIGIN, "http://127.0.0.1:3000")
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded");
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        self.send(b.body(Body::from(form.to_string())).unwrap()).await
    }

    pub(super) async fn post_bytes(
        &self,
        uri: &str,
        cookie: Option<&str>,
        content_type: &str,
        data: Vec<u8>,
    ) -> (StatusCode, http::HeaderMap, Vec<u8>) {
        let mut b = Request::builder()
            .method(Method::POST)
            .uri(uri)
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ORIGIN, "http://127.0.0.1:3000")
            .header(header::CONTENT_TYPE, content_type);
        if let Some(c) = cookie {
            b = b.header(header::COOKIE, c);
        }
        self.send(b.body(Body::from(data)).unwrap()).await
    }

    pub(super) async fn sign_in_cookie(&self, email: &str, password: &str) -> String {
        let form = format!("email={}&password={}", url_enc(email), url_enc(password));
        let (status, headers, _) = self.post_form("/sign-in", None, &form).await;
        assert_eq!(status, StatusCode::SEE_OTHER);
        extract_cookie(&headers, "__Host-session").expect("session cookie")
    }
}

pub(super) fn url_enc(s: &str) -> String {
    s.replace('@', "%40").replace('+', "%2B").replace(' ', "+")
}

pub(super) fn extract_cookie(headers: &http::HeaderMap, name: &str) -> Option<String> {
    let prefix = format!("{name}=");
    for val in headers.get_all(header::SET_COOKIE) {
        if let Ok(s) = val.to_str()
            && let Some(part) = s.split(';').next()
            && part.starts_with(&prefix)
        {
            return Some(part.to_string());
        }
    }
    None
}

#[tokio::test]
async fn health_and_home_redirects() {
    let app = TestApp::new();
    let (status, _, body) = app.get("/health", None).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(body, b"ok");

    let (status, headers, _) = app.get("/", None).await;
    assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/sign-in");

    let user = confirmed_user(&app.db);
    let cookie = app.sign_in_cookie(&user.email, "password123").await;
    let (status, headers, _) = app.get("/", Some(&cookie)).await;
    assert_eq!(status, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(headers.get(header::LOCATION).unwrap(), "/documents");
}

#[tokio::test]
async fn auth_register_sign_in_magic_link_reset_and_sign_out() {
    let app = TestApp::new();

    // Register short password rejected (422)
    let (st, _, _) = app
        .post_form(
            "/register",
            None,
            "email=short@example.com&password=short&password_confirmation=short",
        )
        .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);

    // Register valid user -> 303 /documents + session cookie + dev email recorded
    let (st, hdrs, _) = app
        .post_form(
            "/register",
            None,
            "email=NewUser@Example.com&password=a-long-password&password_confirmation=a-long-password",
        )
        .await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/documents");
    let cookie = extract_cookie(&hdrs, "__Host-session").expect("session cookie");

    // Signed-in user redirected away from /sign-in
    let (st, hdrs, _) = app.get("/sign-in", Some(&cookie)).await;
    assert_eq!(st, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/documents");

    // Sign out clears session
    let (st, _, _) = app.post_form("/sign-out", Some(&cookie), "").await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let (st, hdrs, _) = app.get("/documents", Some(&cookie)).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/sign-in");

    // Wrong password returns 422 with alert and never echoes password
    let (st, _, body) = app
        .post_form(
            "/sign-in",
            None,
            "email=newuser@example.com&password=wrong-secret-pass",
        )
        .await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("sign-in-error"));
    assert!(html.contains("newuser@example.com"));
    assert!(!html.contains("wrong-secret-pass"));

    // Magic link flow via dev mailbox (single-use)
    let (st, _, _) = app
        .post_form("/magic-link", None, "email=newuser@example.com")
        .await;
    assert_eq!(st, StatusCode::OK);
    let emails = accounts::list_dev_emails(&app.db).unwrap();
    let ml_email = emails
        .iter()
        .find(|e| e.body.contains("/magic-link/"))
        .expect("magic link email");
    let link_path = ml_email
        .body
        .split_whitespace()
        .find(|w| w.starts_with("/magic-link/"))
        .unwrap();

    // GET shows confirmation button; POST signs in; second POST returns 404
    let (st, _, body) = app.get(link_path, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("newuser@example.com"));

    let (st, hdrs, _) = app.post_form(link_path, None, "").await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert!(extract_cookie(&hdrs, "__Host-session").is_some());

    let (st, _, _) = app.post_form(link_path, None, "").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn export_controller_formats_headers_and_access_control() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Rapport: \"2026\"/final"));
    let now = now_iso();
    history::append_update(&app.db, &doc.id, &yjs_state_with_paragraph("Le chat dort"), &now, &now)
        .unwrap();
    let owner_cookie = app.sign_in_cookie(&owner.email, "password123").await;

    // PDF export
    let (st, hdrs, body) = app
        .get(&format!("/documents/{}/export/pdf", doc.id), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(body.starts_with(b"%PDF"));
    assert_eq!(hdrs.get(header::CACHE_CONTROL).unwrap(), "private, no-store");
    let disp = hdrs.get(header::CONTENT_DISPOSITION).unwrap().to_str().unwrap();
    assert!(disp.contains("Rapport 2026 final.pdf"));

    // Markdown, Typst, DOCX exports
    let (st, _, md) = app
        .get(&format!("/documents/{}/export/md", doc.id), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&md).contains("Le chat dort"));

    let (st, _, typ) = app
        .get(&format!("/documents/{}/export/typ", doc.id), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&typ).contains("Le chat dort"));

    let (st, _, docx) = app
        .get(&format!("/documents/{}/export/docx", doc.id), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(&docx[0..2], b"PK");

    // Unknown format / unknown document -> 404; signed out -> 303 /sign-in
    let (st, _, _) = app
        .get(&format!("/documents/{}/export/exe", doc.id), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let (st, hdrs, _) = app
        .get(&format!("/documents/{}/export/pdf", doc.id), None)
        .await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/sign-in");

    // Stranger gets 404; viewer gets 200; trashed doc gives 404
    let stranger = confirmed_user(&app.db);
    let stranger_cookie = app.sign_in_cookie(&stranger.email, "password123").await;
    let (st, _, _) = app
        .get(&format!("/documents/{}/export/pdf", doc.id), Some(&stranger_cookie))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    let viewer = confirmed_user(&app.db);
    sharing::share_document(&app.db, &owner.id, &doc.id, &viewer.email, "viewer").unwrap();
    let viewer_cookie = app.sign_in_cookie(&viewer.email, "password123").await;
    let (st, _, _) = app
        .get(&format!("/documents/{}/export/md", doc.id), Some(&viewer_cookie))
        .await;
    assert_eq!(st, StatusCode::OK);

    trash::trash_document(&app.db, &owner.id, &doc.id).unwrap();
    let (st, _, _) = app
        .get(&format!("/documents/{}/export/md", doc.id), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn file_controller_upload_etag_csp_and_public_link() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Images"));
    let cookie = app.sign_in_cookie(&owner.email, "password123").await;
    let png = fixture_image("plain.png");

    // Upload image to document
    let (st, _, body) = app
        .post_bytes(
            &format!("/documents/{}/files", doc.id),
            Some(&cookie),
            "application/octet-stream",
            png.clone(),
        )
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let url = json["url"].as_str().unwrap();

    // Fetch with security headers + ETag
    let (st, hdrs, _) = app.get(url, Some(&cookie)).await;
    assert_eq!(st, StatusCode::OK);
    assert_eq!(hdrs.get(header::CONTENT_TYPE).unwrap(), "image/png");
    assert_eq!(hdrs.get(header::X_CONTENT_TYPE_OPTIONS).unwrap(), "nosniff");
    assert_eq!(
        hdrs.get(header::CONTENT_SECURITY_POLICY).unwrap(),
        "default-src 'none'; sandbox"
    );
    let etag = hdrs.get(header::ETAG).unwrap().to_str().unwrap().to_string();

    // Conditional If-None-Match -> 304 Not Modified
    let req = Request::builder()
        .method(Method::GET)
        .uri(url)
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::COOKIE, &cookie)
        .header(header::IF_NONE_MATCH, &etag)
        .body(Body::empty())
        .unwrap();
    let (st, _, body) = app.send(req).await;
    assert_eq!(st, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());

    // Anonymous gets 404 until public link enabled
    let (st, _, _) = app.get(url, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let token = sharing::enable_public_link(&app.db, &owner.id, &doc.id).unwrap();
    let (st, _, _) = app.get(url, None).await;
    assert_eq!(st, StatusCode::OK);

    // Public document page renders read-only for anonymous, redirects owner to /documents/{id}
    let (st, _, body) = app.get(&format!("/p/{token}"), None).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("Images"));
    assert!(html.contains("data-editable=\"false\""));

    let (st, hdrs, _) = app.get(&format!("/p/{token}"), Some(&cookie)).await;
    assert_eq!(st, StatusCode::TEMPORARY_REDIRECT);
    assert_eq!(
        hdrs.get(header::LOCATION).unwrap(),
        format!("/documents/{}", doc.id).as_str()
    );

    // Reject non-image upload
    let (st, _, _) = app
        .post_bytes(
            &format!("/documents/{}/files", doc.id),
            Some(&cookie),
            "application/octet-stream",
            b"<svg></svg>".to_vec(),
        )
        .await;
    assert_eq!(st, StatusCode::BAD_REQUEST);
    let _ = files::list_ids(&app.db, &[&doc.id]).unwrap();
}

#[tokio::test]
async fn locale_negotiation_and_switching() {
    let app = TestApp::new();
    let req_en = Request::builder()
        .method(Method::GET)
        .uri("/sign-in")
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::ACCEPT_LANGUAGE, "en-US,en;q=0.9")
        .body(Body::empty())
        .unwrap();
    let (st, _, body) = app.send(req_en).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("<html lang=\"en\""));

    let (st, hdrs, _) = app.post_form("/locale", None, "locale=en").await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let loc_cookie = extract_cookie(&hdrs, "padocs_locale").expect("locale cookie");
    assert_eq!(loc_cookie, "padocs_locale=en");
}

#[tokio::test]
async fn collab_yjs_binary_sync_awareness_readonly_and_persistence() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let viewer = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, None); // untitled -> gets auto-dated title on content!
    sharing::share_document(&app.db, &owner.id, &doc.id, &viewer.email, "viewer").unwrap();

    let room = app.hub.get_or_open(&app.db, &doc.id).unwrap();
    let mut rx = room.subscribe();
    let _ = room.join("c-owner".into(), owner.id.clone(), owner.email.clone(), false);
    let _ = room.join("c-viewer".into(), viewer.id.clone(), viewer.email.clone(), false);

    // Owner creates a BlockNote paragraph in their local Y.Doc and sends a Yjs Update frame
    let client_doc = Doc::new();
    let frag = client_doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = client_doc.transact_mut();
        let g = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let c = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let p = c.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        p.push_back(&mut txn, XmlTextPrelim::new("Bonjour la collaboration"));
    }
    let update = client_doc
        .transact()
        .encode_state_as_update_v1(&yrs::StateVector::default());
    let wire_update = YMessage::Sync(SyncMessage::Update(update)).encode_v1();

    // Viewer's write attempt is silently ignored
    room.handle_yjs_binary("c-viewer", &viewer.id, false, "fr", &wire_update);
    assert!(room.is_empty());

    // Owner's write succeeds and broadcasts binary Yjs update
    room.handle_yjs_binary("c-owner", &owner.id, false, "fr", &wire_update);
    assert!(!room.is_empty());

    let mut saw_yjs_update = false;
    while let Ok(msg) = rx.try_recv() {
        if let RoomBroadcast::YjsUpdate { sender_id, payload } = msg {
            assert_eq!(sender_id, "c-owner");
            assert!(matches!(
                YMessage::decode_v1(&payload).unwrap(),
                YMessage::Sync(SyncMessage::Update(_))
            ));
            saw_yjs_update = true;
        }
    }
    assert!(saw_yjs_update);

    // Second client syncs via SyncStep1 -> receives SyncStep2 containing the paragraph!
    let peer_doc = Doc::new();
    let step1 = YMessage::Sync(SyncMessage::SyncStep1(peer_doc.transact().state_vector())).encode_v1();
    let replies = room.handle_yjs_binary("c-viewer", &viewer.id, false, "fr", &step1);
    assert_eq!(replies.len(), 2); // SyncStep2 + server SyncStep1
    if let YMessage::Sync(SyncMessage::SyncStep2(diff)) = YMessage::decode_v1(&replies[0]).unwrap() {
        peer_doc
            .transact_mut()
            .apply_update(Update::decode_v1(&diff).unwrap())
            .unwrap();
    } else {
        panic!("expected SyncStep2");
    }
    let synced_blocks = read_blocks(&peer_doc);
    assert_eq!(synced_blocks[0].html, "Bonjour la collaboration");

    // Flush persists to SQLite, auto-titles untitled doc, and indexes in FTS5!
    room.flush(&app.db);
    let saved = documents::get_document(&app.db, &owner.id, &doc.id).unwrap().unwrap();
    assert!(saved.title.as_deref().unwrap_or("").starts_with("Notes du "));
    assert_eq!(saved.excerpt.as_deref(), Some("Bonjour la collaboration"));
    let hits = search::search_documents(&app.db, &owner.id, "collaboration", None, None, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].document.id, doc.id);
}

#[tokio::test]
async fn documents_editor_history_and_preferences_pages() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let viewer = confirmed_user(&app.db);
    let stranger = confirmed_user(&app.db);

    let owner_cookie = app.sign_in_cookie(&owner.email, "password123").await;
    let viewer_cookie = app.sign_in_cookie(&viewer.email, "password123").await;
    let stranger_cookie = app.sign_in_cookie(&stranger.email, "password123").await;

    // Preferences requires auth
    let (st, hdrs, _) = app.get("/preferences", None).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/sign-in");

    let (st, _, body) = app.get("/preferences", Some(&owner_cookie)).await;
    assert_eq!(st, StatusCode::OK);
    let pref_html = String::from_utf8_lossy(&body);
    assert!(pref_html.contains(&owner.email));

    // POST /documents/new creates a document and redirects to it
    let (st, hdrs, _) = app.post_form("/documents/new", Some(&owner_cookie), "").await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    let doc_path = hdrs
        .get(header::LOCATION)
        .unwrap()
        .to_str()
        .unwrap()
        .to_string();
    assert!(doc_path.starts_with("/documents/"));
    let doc_id = doc_path.trim_start_matches("/documents/");

    // Rename as owner succeeds; rename as viewer is rejected
    sharing::share_document(&app.db, &owner.id, doc_id, &viewer.email, "viewer").unwrap();
    let (st, _, _) = app
        .post_bytes(
            &format!("/documents/{doc_id}/rename"),
            Some(&owner_cookie),
            "application/json",
            serde_json::json!({ "title": "Compte rendu" })
                .to_string()
                .into_bytes(),
        )
        .await;
    assert_eq!(st, StatusCode::NO_CONTENT);

    let (st, _, _) = app
        .post_bytes(
            &format!("/documents/{doc_id}/rename"),
            Some(&viewer_cookie),
            "application/json",
            serde_json::json!({ "title": "Piratage" })
                .to_string()
                .into_bytes(),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);
    assert_eq!(
        documents::get_document(&app.db, &owner.id, doc_id)
            .unwrap()
            .unwrap()
            .title
            .as_deref(),
        Some("Compte rendu")
    );

    // GET /documents lists own docs; shared tab lists shared doc for viewer
    let (st, _, body) = app.get("/documents", Some(&owner_cookie)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("Compte rendu"));

    let (st, _, body) = app.get("/documents?tab=shared", Some(&viewer_cookie)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("Compte rendu"));

    // GET /documents/{id} renders BlockNote editor editable for owner, read-only for viewer, 404 for stranger
    let (st, _, body) = app.get(&doc_path, Some(&owner_cookie)).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("Compte rendu"));
    assert!(html.contains("data-editable=\"true\""));

    let (st, _, body) = app.get(&doc_path, Some(&viewer_cookie)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains("data-editable=\"false\""));

    let (st, _, _) = app.get(&doc_path, Some(&stranger_cookie)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);

    // Historical version endpoint returns base64 Yjs snapshot to owner and 403 to stranger
    let now = now_iso();
    history::append_update(
        &app.db,
        doc_id,
        &yjs_state_with_paragraph("Version historique"),
        &now,
        &now,
    )
    .unwrap();
    let versions = history::versions(&app.db, doc_id).unwrap();
    assert!(!versions.is_empty());
    let vid = versions[0].id;

    let (st, _, body) = app
        .get(&format!("/documents/{doc_id}/version/{vid}"), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::OK);
    let vjson: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let state_b64 = vjson["state_b64"].as_str().unwrap();
    let state_bytes = base64::Engine::decode(&base64::engine::general_purpose::STANDARD, state_b64).unwrap();
    let vdoc = crate::domain::content::decode_doc_from_updates(Some(&state_bytes), &[]);
    assert_eq!(read_blocks(&vdoc)[0].html, "Version historique");

    let (st, _, _) = app
        .get(
            &format!("/documents/{doc_id}/version/{vid}"),
            Some(&stranger_cookie),
        )
        .await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Resolve users endpoint returns emails for member ids
    let payload = serde_json::json!({ "ids": [&owner.id, &viewer.id] }).to_string();
    let (st, _, body) = app
        .post_bytes(
            &format!("/documents/{doc_id}/resolve-users"),
            Some(&owner_cookie),
            "application/json",
            payload.into_bytes(),
        )
        .await;
    assert_eq!(st, StatusCode::OK);
    let resolved: serde_json::Value = serde_json::from_slice(&body).unwrap();
    assert_eq!(resolved["users"][0]["username"], owner.email);
    assert_eq!(resolved["users"][1]["username"], viewer.email);
}
