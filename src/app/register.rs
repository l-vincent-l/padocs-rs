use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, try_context},
    l10n::locale,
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

struct RegisterError {
    email: String,
    message: String,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    if current_user(cx).await?.is_some() {
        return Err(redirect("/documents").into());
    }

    let err = try_context::<RegisterError>(cx);
    let email = err.map(|e| e.email.as_str()).unwrap_or("");

    Ok(view! {
        if err.is_some() {
            (StatusCode::UNPROCESSABLE_ENTITY)
        }
        app_header(sign_in_link: true)
        <main class="px-4 py-12 sm:px-6 sm:py-16">
            <section class="auth-sheet mx-auto w-full max-w-sm overflow-hidden rounded-[4px] border border-(--color-border-strong) bg-base-100 shadow-sheet">
                <div class="flex flex-col gap-4 px-6 pt-6 pb-5 sm:px-7 sm:pt-7">
                    <h1 class="text-2xl font-semibold tracking-tight">(t!(register))</h1>
                    if let Some(e) = err {
                        <p role="alert" class="rounded-[3px] border border-error/40 bg-error/10 px-3 py-2 text-sm">
                            (&e.message)
                        </p>
                    }
                    <form id="register" method="post" action=(href!(submit)) class="flex flex-col gap-3">
                        <label class="flex flex-col gap-1">
                            <span class="text-[13px] font-medium text-base-content/80">(t!(email))</span>
                            <input name="email" type="email" value=(email) autocomplete="username" required="" class="pad-input">
                        </label>
                        <label class="flex flex-col gap-1">
                            <span class="text-[13px] font-medium text-base-content/80">(t!(password))</span>
                            <input name="password" type="password" autocomplete="new-password" required="" minlength="8" class="pad-input">
                        </label>
                        <label class="flex flex-col gap-1">
                            <span class="text-[13px] font-medium text-base-content/80">(t!(password_confirmation))</span>
                            <input name="password_confirmation" type="password" autocomplete="new-password" required="" minlength="8" class="pad-input">
                        </label>
                        <button type="submit" class="pad-btn pad-btn-primary mt-1 w-full">(t!(register))</button>
                    </form>
                </div>
                <footer class="border-t border-(--color-border) bg-(--color-surface-subtle) px-6 py-3.5 text-sm text-base-content/80 sm:px-7">
                    (t!(already_have_account))
                    " "
                    <a id="sign-in-link" href="/sign-in" class="font-medium underline hover:decoration-dotted">
                        (t!(sign_in))
                    </a>
                </footer>
            </section>
        </main>
    })
}

#[derive(Deserialize)]
struct RegisterForm {
    email: String,
    password: String,
    password_confirmation: String,
}

#[route(POST)]
async fn submit(cx: &Cx, Form(form): Form<RegisterForm>) -> Result<SeeOther> {
    let loc = locale(cx).id().to_string();
    match accounts::register_user(
        db(cx),
        &form.email,
        &form.password,
        &form.password_confirmation,
        Some(&loc),
    ) {
        Ok((user, confirm_token)) => {
            let _ = accounts::record_dev_email(
                db(cx),
                &user.email,
                "Confirm your Padocs account",
                &format!("Confirm link: /confirm/{confirm_token}"),
            );
            sign_in_user(cx, &user).await?;
            Ok(see_other("/documents"))
        }
        Err(err) => Err(rewrite(href!(page).resolve(cx), Body::empty())
            .method(Method::GET)
            .with(RegisterError {
                email: form.email,
                message: err.to_string(),
            })
            .into()),
    }
}
