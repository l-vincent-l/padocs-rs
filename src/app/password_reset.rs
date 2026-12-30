pub mod token {
    use serde::Deserialize;
    use topcoat::{
        Result,
        context::Cx,
        router::{
            content::Form,
            error::{SeeOther, bad_request, not_found, see_other},
            module_param, page, route,
        },
        view::{View, view},
    };

    use crate::{auth::db, domain::accounts, t, ui::app_header};

    module_param!(pub token);

    #[page]
    pub async fn show(cx: &Cx) -> Result<impl View> {
        let tok = token(cx);
        if accounts::peek_email_token(db(cx), tok, "reset")?.is_none() {
            return Err(not_found().into());
        }
        let action = format!("/password-reset/{tok}");
        Ok(view! {
            app_header(sign_in_link: true)
            <main class="px-4 py-12 sm:px-6 sm:py-16">
                <section class="mx-auto w-full max-w-sm rounded-[4px] border border-(--color-border-strong) bg-base-100 p-6 shadow-sheet">
                    <h1 class="text-xl font-semibold">(t!(choose_new_password))</h1>
                    <form method="post" action=(action) class="mt-4 flex flex-col gap-3">
                        <label class="flex flex-col gap-1">
                            <span class="text-[13px] font-medium">(t!(password))</span>
                            <input name="password" type="password" required="" minlength="8" class="pad-input">
                        </label>
                        <label class="flex flex-col gap-1">
                            <span class="text-[13px] font-medium">(t!(password_confirmation))</span>
                            <input name="password_confirmation" type="password" required="" minlength="8" class="pad-input">
                        </label>
                        <button type="submit" class="pad-btn pad-btn-primary w-full">(t!(reset_password_button))</button>
                    </form>
                </section>
            </main>
        })
    }

    #[derive(Deserialize)]
    struct PasswordForm {
        password: String,
        password_confirmation: String,
    }

    #[route(POST)]
    pub async fn submit(cx: &Cx, Form(form): Form<PasswordForm>) -> Result<SeeOther> {
        let tok = token(cx);
        accounts::reset_password_with_token(db(cx), tok, &form.password, &form.password_confirmation)
            .map_err(|e| bad_request(e.to_string()))?;
        Ok(see_other("/sign-in"))
    }
}
