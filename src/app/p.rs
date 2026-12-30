pub mod token {
    use topcoat::{
        Result,
        context::Cx,
        router::{error::redirect, module_param, page},
        view::{View, view},
    };

    use crate::{
        app::{BLOCKNOTE_CSS, BLOCKNOTE_JS},
        auth::{current_user, db},
        domain::{documents::get_document, sharing::get_public_document},
        t,
        ui::app_header,
    };

    module_param!(pub token);

    #[page]
    pub async fn show(cx: &Cx) -> Result<impl View> {
        let tok = token(cx).to_string();
        let user = current_user(cx).await?.clone();
        let doc = get_public_document(db(cx), &tok)?;

        if let (Some(u), Some(d)) = (&user, &doc)
            && get_document(db(cx), &u.id, &d.id)?.is_some()
        {
            return Err(redirect(format!("/documents/{}", d.id)).into());
        }

        let untitled = t!(untitled).resolve(cx).into_owned();

        Ok(view! {
            <link rel="stylesheet" href=(BLOCKNOTE_CSS)>
            <script type="module" src=(BLOCKNOTE_JS)></script>
            app_header(user: user.clone(), sign_in_link: true)
            if let Some(d) = doc {
                <div class="doc-stage flex min-h-[calc(100dvh-3rem)] flex-col">
                    <article id="public-document" class="doc-sheet flex flex-1 flex-col">
                        <div class="document-header mx-auto w-full max-w-(--reading-width) px-4 pt-7 sm:px-[54px] sm:pt-10">
                            <p
                                id="public-badge"
                                class="inline-flex items-center gap-1.5 rounded-[2px] border border-(--color-border) bg-(--color-surface-subtle) px-2 py-0.5 font-mono text-[11px] text-base-content/70"
                            >
                                (t!(read_only_public))
                            </p>
                            <h1
                                id="public-title"
                                data-untitled=(&untitled)
                                class="mt-3 break-words text-[26px] font-semibold leading-tight tracking-tight text-(--color-document) sm:text-[34px]"
                            >
                                (d.title.as_deref().unwrap_or(&untitled))
                            </h1>
                            <hr class="mt-4 mb-2 border-t border-(--color-border)">
                        </div>
                        <div
                            data-padocs-editor=""
                            data-document-id=(&d.id)
                            data-public-token=(&tok)
                            data-user-id="public"
                            data-user-name="Reader"
                            data-editable="false"
                            class="w-full flex-1 pt-2 pb-16"
                        >
                            <div data-skeleton="" class="mx-auto flex w-full max-w-(--reading-width) flex-col gap-3 px-4 py-4 animate-pulse sm:px-[54px]">
                                <div class="h-4 w-3/4 rounded-[2px] bg-base-300"></div>
                                <div class="h-4 w-full rounded-[2px] bg-base-300"></div>
                                <div class="h-4 w-5/6 rounded-[2px] bg-base-300"></div>
                            </div>
                            <div data-editor="" hidden=""></div>
                        </div>
                    </article>
                </div>
            } else {
                <section
                    id="public-unavailable"
                    class="mx-auto mt-20 max-w-md rounded-[4px] border border-(--color-border-strong) bg-base-100 p-6 shadow-sheet"
                >
                    <h1 class="text-lg font-semibold">(t!(link_unavailable_title))</h1>
                    <p class="mt-1 text-sm text-base-content/70">(t!(link_unavailable_body))</p>
                    if user.is_none() {
                        <a href="/sign-in" class="pad-btn pad-btn-primary pad-btn-sm mt-4">
                            (t!(sign_in))
                        </a>
                    }
                </section>
            }
        })
    }
}
