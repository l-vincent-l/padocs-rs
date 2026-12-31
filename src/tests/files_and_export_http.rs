use http::{Method, Request, StatusCode, header};
use topcoat::router::Body;

use crate::{
    domain::{files, sharing},
    tests::{
        confirmed_user, create_doc, fixture_image,
        http_and_ws::TestApp,
    },
};

// --- PadocsWeb.FileControllerTest (granular cases) ---

#[tokio::test]
async fn file_upload_without_document_is_readable_by_owner_only() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let stranger = confirmed_user(&app.db);
    let owner_cookie = app.sign_in_cookie(&owner.email, "password123").await;
    let stranger_cookie = app.sign_in_cookie(&stranger.email, "password123").await;

    let (st, _, body) = app
        .post_bytes("/files", Some(&owner_cookie), "application/octet-stream", fixture_image("plain.png"))
        .await;
    assert_eq!(st, StatusCode::CREATED);
    let json: serde_json::Value = serde_json::from_slice(&body).unwrap();
    let id = json["id"].as_str().unwrap();
    let url = json["url"].as_str().unwrap();
    assert_eq!(url, format!("/files/{id}"));

    let (st, _, _) = app.get(url, Some(&owner_cookie)).await;
    assert_eq!(st, StatusCode::OK);
    let (st, _, _) = app.get(url, Some(&stranger_cookie)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = app.get(url, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn file_upload_requires_auth_and_write_access_on_document() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let stranger = confirmed_user(&app.db);
    let viewer = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Notes"));
    sharing::share_document(&app.db, &owner.id, &doc.id, &viewer.email, "viewer").unwrap();
    let path = format!("/documents/{}/files", doc.id);
    let png = fixture_image("plain.png");

    // Anonymous -> 401
    let (st, _, _) = app.post_bytes(&path, None, "application/octet-stream", png.clone()).await;
    assert_eq!(st, StatusCode::UNAUTHORIZED);

    // Stranger -> 403
    let stranger_cookie = app.sign_in_cookie(&stranger.email, "password123").await;
    let (st, _, _) = app.post_bytes(&path, Some(&stranger_cookie), "application/octet-stream", png.clone()).await;
    assert_eq!(st, StatusCode::FORBIDDEN);

    // Viewer -> 403
    let viewer_cookie = app.sign_in_cookie(&viewer.email, "password123").await;
    let (st, _, _) = app.post_bytes(&path, Some(&viewer_cookie), "application/octet-stream", png).await;
    assert_eq!(st, StatusCode::FORBIDDEN);
}

#[tokio::test]
async fn file_get_handles_etag_lists_wildcard_quoted_comma_star_and_unknown_uuid() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Public"));
    let stored = files::upload_image(&app.db, &owner.id, Some(&doc.id), &fixture_image("plain.png")).unwrap();
    sharing::enable_public_link(&app.db, &owner.id, &doc.id).unwrap();
    let url = format!("/files/{}", stored.id);

    let (st, hdrs, _) = app.get(&url, None).await;
    assert_eq!(st, StatusCode::OK);
    let etag = hdrs.get(header::ETAG).unwrap().to_str().unwrap().to_string();
    assert_eq!(
        hdrs.get(header::CACHE_CONTROL).unwrap(),
        "private, max-age=86400, immutable"
    );

    // Comma list containing ETag -> 304
    let req = Request::builder()
        .method(Method::GET)
        .uri(&url)
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::IF_NONE_MATCH, format!("\"other\", {etag}"))
        .body(Body::empty())
        .unwrap();
    let (st, _, body) = app.send(req).await;
    assert_eq!(st, StatusCode::NOT_MODIFIED);
    assert!(body.is_empty());

    // Wildcard `*` -> 304
    let req = Request::builder()
        .method(Method::GET)
        .uri(&url)
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::IF_NONE_MATCH, "*")
        .body(Body::empty())
        .unwrap();
    let (st, _, _) = app.send(req).await;
    assert_eq!(st, StatusCode::NOT_MODIFIED);

    // Quoted comma-star `"a,*,b"` must NOT match wildcard -> 200
    let req = Request::builder()
        .method(Method::GET)
        .uri(&url)
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::IF_NONE_MATCH, "\"a,*,b\"")
        .body(Body::empty())
        .unwrap();
    let (st, _, body) = app.send(req).await;
    assert_eq!(st, StatusCode::OK);
    assert!(!body.is_empty());

    // Unknown UUID -> 404
    let owner_cookie = app.sign_in_cookie(&owner.email, "password123").await;
    let (st, _, _) = app
        .get(&format!("/files/{}", uuid::Uuid::new_v4()), Some(&owner_cookie))
        .await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn file_get_returns_503_when_local_file_is_missing_on_disk() {
    let app = TestApp::new();
    let owner = confirmed_user(&app.db);
    let doc = create_doc(&app.db, &owner, Some("Notes"));
    let stored = files::upload_image(&app.db, &owner.id, Some(&doc.id), &fixture_image("plain.png")).unwrap();
    let owner_cookie = app.sign_in_cookie(&owner.email, "password123").await;

    // Delete file directly on disk while DB row still exists
    std::fs::remove_file(app.db.files_dir().join(&stored.id)).unwrap();
    let url = format!("/files/{}", stored.id);

    let (st, _, _) = app.get(&url, Some(&owner_cookie)).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);

    // Even with matching If-None-Match, still 503
    let req = Request::builder()
        .method(Method::GET)
        .uri(&url)
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::COOKIE, &owner_cookie)
        .header(header::IF_NONE_MATCH, format!("\"{}\"", stored.id))
        .body(Body::empty())
        .unwrap();
    let (st, _, _) = app.send(req).await;
    assert_eq!(st, StatusCode::SERVICE_UNAVAILABLE);
}
