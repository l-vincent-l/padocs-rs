use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, try_context},
    router::{
        Body, Method, StatusCode,
        content::Form,
        error::{SeeOther, redirect, rewrite, see_other},
        href, page, route,
    },
    view::{View, view},
};

use crate::{
    auth::{current_user, db, sign_in_user},
    domain::accounts,
    t,
    ui::app_header,
};

struct SignInFeedback {
    email: String,
    error: Option<String>,
    notice: Option<String>,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    if current_user(cx).await?.is_some() {
        return Err(redirect("/documents").into());
    }

    let fb = try_context::<SignInFeedback>(cx);
    let email = fb.map(|f| f.email.as_str()).unwrap_or("");
    let error = fb.and_then(|f| f.error.as_deref());
    let notice = fb.and_then(|f| f.notice.as_deref());

    Ok(view! {
        if error.is_some() {
            (StatusCode::UNPROCESSABLE_ENTITY)
        }
        app_header(sign_in_link: false)
        <main class="px-4 py-12 sm:px-6 sm:py-16">
            <section class="auth-sheet mx-auto w-full max-w-sm overflow-hidden rounded-[4px] border border-(--color-border-strong) bg-base-100 shadow-sheet">
                <div class="flex flex-col gap-4 px-6 pt-6 pb-5 sm:px-7 sm:pt-7">
                    <h1 class="text-2xl font-semibold tracking-tight">(t!(sign_in))</h1>

                    if let Some(err) = error {
                        <p
                            id="sign-in-error"
                            role="alert"
                            class="rounded-[3px] border border-error/40 bg-error/10 px-3 py-2 text-sm text-base-content"
                        >
                            (err)
                        </p>
                    }
                    if let Some(msg) = notice {
                        <p
                            role="status"
                            class="rounded-[3px] border border-success/40 bg-success/10 px-3 py-2 text-sm text-base-content"
                        >
                            (msg)
                        </p>
                    }

                    <form id="password-sign-in" method="post" action=(href!(submit)) class="flex flex-col gap-3">
                        <label class="flex flex-col gap-1">
                            <span class="text-[13px] font-medium text-base-content/80">(t!(email))</span>
                            <input
                                name="email"
                                type="email"
                                value=(email)
                                autocomplete="username"
                                required=""
                                class="pad-input"
                            >
                        </label>
                        <label class="flex flex-col gap-1">
                            <span class="text-[13px] font-medium text-base-content/80">(t!(password))</span>
                            <input
                                name="password"
                                type="password"
                                autocomplete="current-password"
                                class="pad-input"
                            >
                        </label>
                        <div class="flex items-center justify-between text-xs">
                            <label class="flex cursor-pointer items-center gap-1.5">
                                <input type="checkbox" name="remember_me" value="true" checked="">
                                <span>(t!(remember_me))</span>
                            </label>
                            <a href="/reset" class="underline hover:decoration-dotted">(t!(forgot_password))</a>
                        </div>
                        <button type="submit" class="pad-btn pad-btn-primary w-full">(t!(sign_in))</button>

                        <div class="my-1 flex items-center gap-3 text-xs text-base-content/60">
                            <span class="h-px flex-1 bg-(--color-border)"></span>
                            <span>(t!(or_divider))</span>
                            <span class="h-px flex-1 bg-(--color-border)"></span>
                        </div>

                        <button
                            id="magic-link-submit"
                            type="submit"
                            formaction="/magic-link"
                            class="pad-btn w-full"
                        >
                            (t!(magic_link_button))
                        </button>
                    </form>
                </div>
                <footer class="border-t border-(--color-border) bg-(--color-surface-subtle) px-6 py-3.5 text-sm text-base-content/80 sm:px-7">
                    (t!(no_account_yet))
                    " "
                    <a id="register-link" href="/register" class="font-medium underline hover:decoration-dotted">
                        (t!(create_account))
                    </a>
                </footer>
            </section>
        </main>
    })
}

#[derive(Deserialize)]
struct SignInForm {
    email: String,
    #[serde(default)]
    password: String,
}

#[route(POST)]
async fn submit(cx: &Cx, Form(form): Form<SignInForm>) -> Result<SeeOther> {
    match accounts::authenticate(db(cx), &form.email, &form.password) {
        Ok(user) => {
            sign_in_user(cx, &user).await?;
            Ok(see_other("/documents"))
        }
        Err(err) => Err(rewrite(href!(page).resolve(cx), Body::empty())
            .method(Method::GET)
            .with(SignInFeedback {
                email: form.email,
                error: Some(err.to_string()),
                notice: None,
            })
            .into()),
    }
}

#[derive(Deserialize)]
struct MagicLinkForm {
    email: String,
}

#[route(POST "/magic-link")]
async fn request_magic_link(cx: &Cx, Form(form): Form<MagicLinkForm>) -> Result<SeeOther> {
    let loc = topcoat::l10n::locale(cx).id().to_string();
    if let Ok(Some(user)) = accounts::get_or_register_magic_link_user(db(cx), &form.email, Some(&loc))
        && let Ok(token) = accounts::create_email_token(db(cx), &user.id, "magic_link", &user.email, 900)
    {
        let link = format!("/magic-link/{token}");
        let _ = accounts::record_dev_email(
            db(cx),
            &user.email,
            "Sign in to Padocs",
            &format!("Click here to sign in: {link}"),
        );
    }

    Err(rewrite(href!(page).resolve(cx), Body::empty())
        .method(Method::GET)
        .with(SignInFeedback {
            email: form.email,
            error: None,
            notice: Some("If an account exists for this address, a sign-in link has been sent (check /dev/mailbox in local dev).".to_string()),
        })
        .into())
}
