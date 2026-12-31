pub mod confirm;
pub mod dev;
pub mod documents;
pub mod files;
pub mod magic_link;
pub mod p;
pub mod password_reset;
pub mod preferences;
pub mod register;
pub mod reset;
pub mod sign_in;
pub mod sign_out;
pub mod ws;

use serde::Deserialize;
use topcoat::{
    Result,
    asset::{Asset, AssetBundle, RouterBuilderAssetExt, asset},
    context::Cx,
    cookie::CookieLayer,
    l10n::locale,
    metadata::Metadata,
    router::{
        Body, BodyLimit, Next, RouterBuilder, RouterBuilderDirectoryExt, RouterBuilderDiscoverExt,
        Slot, StatusCode,
        content::Form,
        error::{SeeOther, redirect, see_other},
        layer, layout, module_router, page, request, route,
        response::Response,
    },
    runtime::RuntimeLayer,
    tailwind,
    view::{View, view},
};

use crate::{
    auth::{current_user, db, parse_supported_locale, resolve_request_locale, set_locale_cookie},
    domain::accounts,
};

const APP_JS: Asset = asset!("./assets/app.js");
pub const BLOCKNOTE_JS: Asset = asset!("./assets/blocknote.js");
pub const BLOCKNOTE_CSS: Asset = asset!("./assets/blocknote.css");

pub fn router(bundle: AssetBundle) -> RouterBuilder {
    module_router!()
        .discover()
        .assets(bundle)
        .public_dir("./static")
        .with(BodyLimit::max(50 * 1024 * 1024))
        .layer(CookieLayer::new())
        .layer(RuntimeLayer::new())
}

#[layer]
async fn set_locale_layer(cx: &Cx, body: Body, next: Next<'_>) -> Result<Response> {
    let loc = resolve_request_locale(cx).await;
    next.run(&cx.with(loc), body).await
}

#[layout(with(Metadata::new().title("Padocs")))]
async fn root(cx: &Cx, slot: Slot<'_>) -> Result<impl View> {
    let loc = locale(cx);
    Ok(view! {
        <!DOCTYPE html>
        <html lang=(loc.id()) dir=(loc.id().direction())>
            <head>
                <meta charset="utf-8">
                <meta name="viewport" content="width=device-width, initial-scale=1, interactive-widget=resizes-content">
                topcoat::metadata::tags()
                <link rel="icon" href="/favicon.ico">
                <link rel="stylesheet" href=(tailwind::stylesheet!())>
                topcoat::runtime::script()
                topcoat::dev::script()
                <script defer="" src=(APP_JS)></script>
            </head>
            <body>
                (slot)
            </body>
        </html>
    })
}

#[page]
async fn home(cx: &Cx) -> Result<()> {
    if current_user(cx).await?.is_some() {
        Err(redirect("/documents").into())
    } else {
        Err(redirect("/sign-in").into())
    }
}

#[route(GET "/health")]
async fn health(cx: &Cx) -> Result<(StatusCode, &'static str)> {
    let _ = db(cx).lock().execute("SELECT 1", []);
    Ok((StatusCode::OK, "ok"))
}

#[derive(Deserialize)]
struct LocaleForm {
    locale: String,
}

#[route(POST "/locale")]
async fn update_locale(cx: &Cx, Form(form): Form<LocaleForm>) -> Result<SeeOther> {
    if let Some(parsed) = parse_supported_locale(&form.locale) {
        let code = parsed.id().to_string();
        set_locale_cookie(cx, &code);
        if let Some(user) = current_user(cx).await? {
            let _ = accounts::update_user_locale(db(cx), &user.id, &code);
        }
    }
    let req_headers = request::headers(cx);
    let host = req_headers
        .get(http::header::HOST)
        .and_then(|h| h.to_str().ok());
    let back = req_headers
        .get(http::header::REFERER)
        .and_then(|h| h.to_str().ok())
        .and_then(|r| safe_local_referer(r, host))
        .unwrap_or_else(|| "/documents".to_string());
    Ok(see_other(back))
}

fn safe_local_referer(raw: &str, expected_host: Option<&str>) -> Option<String> {
    if let Some(idx) = raw.find("://") {
        let rest = &raw[idx + 3..];
        let path_idx = rest.find('/')?;
        let authority = &rest[..path_idx];
        if let Some(host) = expected_host
            && !authority.eq_ignore_ascii_case(host)
        {
            return None;
        }
        let path = &rest[path_idx..];
        if path.starts_with('/') && !path.starts_with("//") && !path.contains('\\') {
            return Some(path.to_string());
        }
    } else if raw.starts_with('/') && !raw.starts_with("//") && !raw.contains('\\') {
        return Some(raw.to_string());
    }
    None
}
