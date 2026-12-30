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
        auth::{db, sign_in_user},
        domain::accounts,
        t,
        ui::app_header,
    };

    module_param!(pub token);

    #[page]
    pub async fn show(cx: &Cx) -> Result<impl View> {
        let tok = token(cx);
        let Some(user) = accounts::peek_email_token(db(cx), tok, "magic_link")? else {
            return Err(not_found().into());
        };
        let action = format!("/magic-link/{tok}");
        Ok(view! {
            app_header(sign_in_link: false)
            <main class="px-4 py-12 sm:px-6 sm:py-16">
                <section class="mx-auto w-full max-w-sm rounded-[4px] border border-(--color-border-strong) bg-base-100 p-6 shadow-sheet">
                    <h1 class="text-xl font-semibold">(t!(sign_in))</h1>
                    <p class="mt-2 text-sm text-base-content/80">(user.email)</p>
                    <form method="post" action=(action) class="mt-4">
                        <button type="submit" class="pad-btn pad-btn-primary w-full">(t!(sign_in))</button>
                    </form>
                </section>
            </main>
        })
    }

    #[route(POST)]
    pub async fn consume(cx: &Cx) -> Result<SeeOther> {
        let tok = token(cx);
        let user = accounts::consume_email_token(db(cx), tok, "magic_link")
            .map_err(|_| not_found())?;
        sign_in_user(cx, &user).await?;
        Ok(see_other("/documents"))
    }
}
