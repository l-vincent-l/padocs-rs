pub mod token {
    use topcoat::{
        Result,
        context::Cx,
        router::{
            error::{SeeOther, not_found, see_other},
            module_param, page, route,
        },
        view::{View, view},
    };

    use crate::{
        auth::{current_user, db, require_user},
        domain::accounts,
        ui::app_header,
    };

    module_param!(pub token);

    #[page]
    pub async fn show(cx: &Cx) -> Result<impl View> {
        let cur = require_user(cx).await?;
        let tok = token(cx);
        let Some(user) = accounts::peek_email_token(db(cx), tok, "confirm")? else {
            return Err(not_found().into());
        };
        if cur.id != user.id {
            return Err(not_found().into());
        }
        let action = format!("/confirm/{tok}");
        Ok(view! {
            app_header(sign_in_link: true)
            <main class="px-4 py-12 sm:px-6 sm:py-16">
                <section class="mx-auto w-full max-w-sm rounded-[4px] border border-(--color-border-strong) bg-base-100 p-6 shadow-sheet">
                    <h1 class="text-xl font-semibold">"Confirm email"</h1>
                    <p class="mt-2 text-sm text-base-content/80">(user.email)</p>
                    <form method="post" action=(action) class="mt-4">
                        <button type="submit" class="pad-btn pad-btn-primary w-full">"Confirm"</button>
                    </form>
                </section>
            </main>
        })
    }

    #[route(POST)]
    pub async fn consume(cx: &Cx) -> Result<SeeOther> {
        let Some(cur) = current_user(cx).await? else {
            return Ok(see_other("/sign-in"));
        };
        let tok = token(cx);
        let Some(target) = accounts::peek_email_token(db(cx), tok, "confirm")? else {
            return Err(not_found().into());
        };
        if target.id != cur.id {
            return Err(not_found().into());
        }
        let _ = accounts::consume_email_token(db(cx), tok, "confirm")
            .map_err(|_| not_found())?;
        Ok(see_other("/documents"))
    }
}
