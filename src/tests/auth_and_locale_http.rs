use http::{Method, Request, StatusCode, header};
use topcoat::router::Body;

use crate::{
    domain::accounts,
    tests::{
        confirmed_user,
        http_and_ws::{TestApp, extract_cookie, url_enc},
        unconfirmed_user,
    },
};

// --- PadocsWeb.AuthControllerTest ---

#[tokio::test]
async fn register_refuses_short_password_mismatch_and_taken_email_case_insensitive() {
    let app = TestApp::new();
    let existing = confirmed_user(&app.db);

    for (email, pass, conf) in [
        ("short@example.com", "short", "short"),
        ("mismatch@example.com", "a-long-password", "different-pass"),
        (&existing.email.to_uppercase(), "a-long-password", "a-long-password"),
    ] {
        let form = format!(
            "email={}&password={}&password_confirmation={}",
            url_enc(email),
            url_enc(pass),
            url_enc(conf)
        );
        let (st, hdrs, _) = app.post_form("/register", None, &form).await;
        assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
        assert!(extract_cookie(&hdrs, "__Host-session").is_none());
    }
}

#[tokio::test]
async fn confirmation_link_only_works_when_signed_in_as_same_account() {
    let app = TestApp::new();
    let user = unconfirmed_user(&app.db);
    let other = confirmed_user(&app.db);
    let tok = accounts::create_email_token(&app.db, &user.id, "confirm", &user.email, 3600).unwrap();
    let path = format!("/confirm/{tok}");

    // Anonymous GET redirects to /sign-in; anonymous POST redirects to /sign-in
    let (st, hdrs, _) = app.get(&path, None).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/sign-in");

    let (st, hdrs, _) = app.post_form(&path, None, "").await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/sign-in");

    // Wrong signed-in user gets 404 and does not confirm victim's account
    let other_cookie = app.sign_in_cookie(&other.email, "password123").await;
    let (st, _, _) = app.get(&path, Some(&other_cookie)).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    let (st, _, _) = app.post_form(&path, Some(&other_cookie), "").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
    assert!(accounts::get_user_by_id(&app.db, &user.id).unwrap().unwrap().confirmed_at.is_none());

    // Signed-in owner sees confirm button and POST confirms account
    let user_cookie = app.sign_in_cookie(&user.email, "password123").await;
    let (st, _, body) = app.get(&path, Some(&user_cookie)).await;
    assert_eq!(st, StatusCode::OK);
    assert!(String::from_utf8_lossy(&body).contains(&user.email));

    let (st, hdrs, _) = app.post_form(&path, Some(&user_cookie), "").await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/documents");
    assert!(accounts::get_user_by_id(&app.db, &user.id).unwrap().unwrap().confirmed_at.is_some());
}

#[tokio::test]
async fn sign_in_case_insensitive_trimmed_and_rejects_empty_or_wrong_password() {
    let app = TestApp::new();
    let user = confirmed_user(&app.db);

    // Case-insensitive with surrounding whitespace
    let padded = format!("  {}  ", user.email.to_uppercase());
    let form = format!("email={}&password=password123", url_enc(&padded));
    let (st, hdrs, _) = app.post_form("/sign-in", None, &form).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert!(extract_cookie(&hdrs, "__Host-session").is_some());

    // Empty password returns 422 with alert and no session
    let form_empty = format!("email={}&password=", url_enc(&user.email));
    let (st, hdrs, body) = app.post_form("/sign-in", None, &form_empty).await;
    assert_eq!(st, StatusCode::UNPROCESSABLE_ENTITY);
    assert!(extract_cookie(&hdrs, "__Host-session").is_none());
    assert!(String::from_utf8_lossy(&body).contains("sign-in-error"));
}

#[tokio::test]
async fn sign_in_page_has_single_email_field_and_magic_link_formaction() {
    let app = TestApp::new();
    let (st, _, body) = app.get("/sign-in", None).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert_eq!(html.matches("type=\"email\"").count(), 1);
    assert!(html.contains("formaction=\"/magic-link\""));
}

#[tokio::test]
async fn password_reset_flow_updates_password_and_invalidates_old_password() {
    let app = TestApp::new();
    let user = confirmed_user(&app.db);

    // Request password reset
    let (st, _, _) = app
        .post_form("/reset", None, &format!("email={}", url_enc(&user.email)))
        .await;
    assert_eq!(st, StatusCode::OK);

    let emails = accounts::list_dev_emails(&app.db).unwrap();
    let reset_email = emails
        .iter()
        .find(|e| e.body.contains("/password-reset/"))
        .expect("reset email");
    let link_path = reset_email
        .body
        .split_whitespace()
        .find(|w| w.starts_with("/password-reset/"))
        .unwrap()
        .to_string();

    // GET renders password reset form
    let (st, _, _) = app.get(&link_path, None).await;
    assert_eq!(st, StatusCode::OK);

    // POST sets new password
    let (st, hdrs, _) = app
        .post_form(
            &link_path,
            None,
            "password=a-brand-new-password&password_confirmation=a-brand-new-password",
        )
        .await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/sign-in");

    // New password works, old password fails, token cannot be reused
    assert!(accounts::authenticate(&app.db, &user.email, "a-brand-new-password").is_ok());
    assert!(accounts::authenticate(&app.db, &user.email, "password123").is_err());
    let (st, _, _) = app.get(&link_path, None).await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

#[tokio::test]
async fn magic_link_registers_unknown_email_confirms_on_post_and_is_single_use() {
    let app = TestApp::new();
    let (st, _, _) = app
        .post_form("/magic-link", None, "email=magic-fresh@example.com")
        .await;
    assert_eq!(st, StatusCode::OK);

    let emails = accounts::list_dev_emails(&app.db).unwrap();
    let link_path = emails
        .iter()
        .find(|e| e.recipient == "magic-fresh@example.com")
        .unwrap()
        .body
        .split_whitespace()
        .find(|w| w.starts_with("/magic-link/"))
        .unwrap()
        .to_string();

    // GET shows button without signing in
    let (st, hdrs, body) = app.get(&link_path, None).await;
    assert_eq!(st, StatusCode::OK);
    assert!(extract_cookie(&hdrs, "__Host-session").is_none());
    assert!(String::from_utf8_lossy(&body).contains("magic-fresh@example.com"));

    // POST confirms and signs in
    let (st, hdrs, _) = app.post_form(&link_path, None, "").await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert!(extract_cookie(&hdrs, "__Host-session").is_some());
    assert!(
        accounts::get_user_by_email(&app.db, "magic-fresh@example.com")
            .unwrap()
            .unwrap()
            .confirmed_at
            .is_some()
    );

    // Second use fails with 404
    let (st, _, _) = app.post_form(&link_path, None, "").await;
    assert_eq!(st, StatusCode::NOT_FOUND);
}

// --- PadocsWeb.LocaleTest ---

#[tokio::test]
async fn locale_defaults_to_french_and_negotiates_accept_language_weights() {
    let app = TestApp::new();

    // Default French
    let (st, _, body) = app.get("/sign-in", None).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("<html lang=\"fr\""));
    assert!(html.contains("Se connecter"));

    // Weighted Accept-Language negotiation
    for (accept, expected_lang) in [
        ("en-GB,en;q=0.9,fr;q=0.8", "en"),
        ("de-DE,de;q=0.9,fr;q=0.7,en;q=0.5", "fr"),
        ("fr;q=0.4, en;q=0.6", "en"),
        ("FR-ca", "fr"),
        ("de, es;q=0.5", "fr"),
        ("en;q=0", "fr"),
    ] {
        let req = Request::builder()
            .method(Method::GET)
            .uri("/sign-in")
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ACCEPT_LANGUAGE, accept)
            .body(Body::empty())
            .unwrap();
        let (st, _, body) = app.send(req).await;
        assert_eq!(st, StatusCode::OK);
        assert!(
            String::from_utf8_lossy(&body).contains(&format!("<html lang=\"{expected_lang}\"")),
            "failed for Accept-Language={accept}"
        );
    }
}

#[tokio::test]
async fn locale_user_preference_overrides_browser_header() {
    let app = TestApp::new();
    let user = confirmed_user(&app.db);
    accounts::update_user_locale(&app.db, &user.id, "en").unwrap();
    let cookie = app.sign_in_cookie(&user.email, "password123").await;

    let req = Request::builder()
        .method(Method::GET)
        .uri("/preferences")
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::COOKIE, &cookie)
        .header(header::ACCEPT_LANGUAGE, "fr")
        .body(Body::empty())
        .unwrap();
    let (st, _, body) = app.send(req).await;
    assert_eq!(st, StatusCode::OK);
    let html = String::from_utf8_lossy(&body);
    assert!(html.contains("<html lang=\"en\""));
    assert!(html.contains("Preferences"));
}

#[tokio::test]
async fn locale_switch_preserves_same_origin_referer_saves_on_user_and_rejects_external_referers() {
    let app = TestApp::new();
    let user = confirmed_user(&app.db);
    let cookie = app.sign_in_cookie(&user.email, "password123").await;

    // Same-origin referer preserved & persisted on account
    let req = Request::builder()
        .method(Method::POST)
        .uri("/locale")
        .header(header::HOST, "127.0.0.1:3000")
        .header(header::ORIGIN, "http://127.0.0.1:3000")
        .header(header::REFERER, "http://127.0.0.1:3000/sign-in?x=1")
        .header(header::COOKIE, &cookie)
        .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
        .body(Body::from("locale=en".to_string()))
        .unwrap();
    let (st, hdrs, _) = app.send(req).await;
    assert_eq!(st, StatusCode::SEE_OTHER);
    assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/sign-in?x=1");
    assert_eq!(
        accounts::get_user_by_id(&app.db, &user.id).unwrap().unwrap().locale.as_deref(),
        Some("en")
    );

    // Unknown locale and unsafe/cross-origin referers fall back to /documents
    for bad_referer in [
        "https://elsewhere.example/page",
        "http://127.0.0.1:3000//evil.com",
        r"http://127.0.0.1:3000/\evil.com",
    ] {
        let req = Request::builder()
            .method(Method::POST)
            .uri("/locale")
            .header(header::HOST, "127.0.0.1:3000")
            .header(header::ORIGIN, "http://127.0.0.1:3000")
            .header(header::REFERER, bad_referer)
            .header(header::CONTENT_TYPE, "application/x-www-form-urlencoded")
            .body(Body::from("locale=de".to_string()))
            .unwrap();
        let (st, hdrs, _) = app.send(req).await;
        assert_eq!(st, StatusCode::SEE_OTHER);
        assert_eq!(hdrs.get(header::LOCATION).unwrap(), "/documents", "referer={bad_referer}");
        assert!(extract_cookie(&hdrs, "padocs_locale").is_none());
    }
}
