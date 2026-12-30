use serde::Deserialize;
use topcoat::{
    Result,
    context::{Cx, try_context},
    router::{
        Body, Method,
        content::Form,
        error::{SeeOther, rewrite},
        href, page, route,
    },
    view::{View, view},
};

use crate::{auth::db, domain::accounts, t, ui::app_header};

struct ResetSent(String);

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let sent = try_context::<ResetSent>(cx);
    Ok(view! {
        app_header(sign_in_link: true)
        <main class="px-4 py-12 sm:px-6 sm:py-16">
            <section class="auth-sheet mx-auto w-full max-w-sm overflow-hidden rounded-[4px] border border-(--color-border-strong) bg-base-100 shadow-sheet">
                <div class="flex flex-col gap-4 px-6 pt-6 pb-5 sm:px-7 sm:pt-7">
                    <h1 class="text-2xl font-semibold tracking-tight">(t!(reset_password_title))</h1>
                    <p class="text-sm text-base-content/75">(t!(reset_password_hint))</p>
                    if let Some(msg) = sent {
                        <p role="status" class="rounded-[3px] border border-success/40 bg-success/10 px-3 py-2 text-sm">
                            (&msg.0)
                        </p>
                    }
                    <form method="post" action=(href!(submit)) class="flex flex-col gap-3">
                        <label class="flex flex-col gap-1">
                            <span class="text-[13px] font-medium text-base-content/80">(t!(email))</span>
                            <input name="email" type="email" autocomplete="username" required="" class="pad-input">
                        </label>
                        <button type="submit" class="pad-btn pad-btn-primary w-full">(t!(send_reset_link))</button>
                    </form>
                </div>
                <footer class="border-t border-(--color-border) bg-(--color-surface-subtle) px-6 py-3.5 text-sm">
                    <a href="/sign-in" class="font-medium underline hover:decoration-dotted">(t!(back_to_sign_in))</a>
                </footer>
            </section>
        </main>
    })
}

#[derive(Deserialize)]
struct ResetForm {
    email: String,
}

#[route(POST)]
async fn submit(cx: &Cx, Form(form): Form<ResetForm>) -> Result<SeeOther> {
    if let Ok(Some(user)) = accounts::get_user_by_email(db(cx), &form.email)
        && let Ok(token) = accounts::create_email_token(db(cx), &user.id, "reset", &user.email, 3600)
    {
        let _ = accounts::record_dev_email(
            db(cx),
            &user.email,
            "Reset your Padocs password",
            &format!("Reset link: /password-reset/{token}"),
        );
    }
    Err(rewrite(href!(page).resolve(cx), Body::empty())
        .method(Method::GET)
        .with(ResetSent(
            "If an account exists for this address, a reset link has been sent (check /dev/mailbox in local dev).".to_string(),
        ))
        .into())
}
