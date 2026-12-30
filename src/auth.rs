use topcoat::{
    Result,
    context::{Cx, context, memoize},
    cookie::{Cookie, Cookies, SameSite, cookies},
    l10n::{Locale, accept_language, locale, negotiate},
    router::error::see_other,
    session,
};

use crate::{
    collab::CollabHub,
    db::Db,
    domain::accounts::{self, User},
};

pub const LOCALES: [Locale; 2] = [locale!("fr"), locale!("en")];
pub const LOCALE_COOKIE: &str = "padocs_locale";

pub fn db(cx: &Cx) -> &Db {
    context::<Db>(cx)
}

pub fn hub(cx: &Cx) -> &CollabHub {
    context::<CollabHub>(cx)
}

#[memoize(as_ref)]
async fn current_user_cached(cx: &Cx) -> Result<Option<User>> {
    let Some(token_hash) = session::token_hash(cx).await? else {
        return Ok(None);
    };
    let user = accounts::get_user_by_session(db(cx), &token_hash)?;
    Ok(user)
}

pub async fn current_user(cx: &Cx) -> Result<Option<User>> {
    Ok(current_user_cached(cx).await?.clone())
}

pub async fn require_user(cx: &Cx) -> Result<User> {
    if let Some(user) = current_user(cx).await?.clone() {
        Ok(user)
    } else {
        Err(see_other("/sign-in").into())
    }
}

pub async fn sign_in_user(cx: &Cx, user: &User) -> Result<()> {
    let sess = session::start(cx).await?;
    accounts::create_session(db(cx), &sess, &user.id)?;
    Ok(())
}

pub async fn sign_out_user(cx: &Cx) -> Result<()> {
    if let Some(token_hash) = session::stop(cx).await? {
        let _ = accounts::delete_session(db(cx), &token_hash);
    }
    Ok(())
}

pub async fn resolve_request_locale(cx: &Cx) -> Locale {
    // 1. Signed-in user's saved locale
    if let Ok(Some(user)) = current_user(cx).await
        && let Some(ref code) = user.locale
        && let Some(parsed) = parse_supported_locale(code)
    {
        return parsed;
    }

    // 2. Explicit locale cookie
    if let Some(cookie) = cookies(cx).get(LOCALE_COOKIE)
        && let Some(parsed) = parse_supported_locale(cookie.value())
    {
        return parsed;
    }

    // 3. Accept-Language header
    negotiate(accept_language(cx), &LOCALES)
        .cloned()
        .unwrap_or_else(|| locale!("fr"))
}

pub fn parse_supported_locale(code: &str) -> Option<Locale> {
    match code.trim().to_lowercase().as_str() {
        "fr" | "fr-fr" => Some(locale!("fr")),
        "en" | "en-us" | "en-gb" => Some(locale!("en")),
        _ => None,
    }
}

pub fn set_locale_cookie(cx: &Cx, code: &str) {
    let cookie = Cookie::build((LOCALE_COOKIE, code.to_string()))
        .path("/")
        .same_site(SameSite::Lax)
        .build();
    cookies(cx).add(cookie);
}
