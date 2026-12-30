use topcoat::{
    Result,
    context::Cx,
    l10n::locale,
    router::{page, query_params},
    view::{View, view},
};

use crate::{auth::require_user, t, ui::app_header};

#[query_params]
struct PrefQuery {
    return_to: Option<String>,
}

fn sanitize_return_to(raw: Option<&str>) -> String {
    match raw {
        Some(p) if p.starts_with("/documents") && !p.contains("//") && !p.contains('\\') => {
            p.to_string()
        }
        _ => "/documents".to_string(),
    }
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let q = query_params::<PrefQuery>(cx).ok();
    let return_to = sanitize_return_to(q.and_then(|x| x.return_to.as_deref()));
    let cur_loc = locale(cx).id().to_string();
    let is_fr = cur_loc.starts_with("fr");
    let back_label = if return_to.starts_with("/documents/") {
        t!(back_to_document)
    } else {
        t!(back_to_documents)
    };

    Ok(view! {
        app_header(user: Some(user.clone()), return_to: Some(return_to.clone()))
        <main class="px-4 py-10 sm:px-6">
            <div class="mx-auto max-w-2xl space-y-7 rounded-[3px] border border-(--color-border-strong) bg-base-100 p-6 shadow-sheet sm:p-8">
                <div>
                    <a
                        id="preferences-back"
                        href=(&return_to)
                        class="inline-flex items-center gap-1 font-mono text-xs text-base-content/65 hover:text-base-content"
                    >
                        "← " (back_label)
                    </a>
                    <h1 class="mt-2 text-2xl font-semibold tracking-tight">(t!(preferences))</h1>
                </div>

                <section class="border-t border-(--color-border) pt-5">
                    <h2 class="mb-1 font-mono text-xs font-medium uppercase tracking-wider text-base-content/70">
                        (t!(language))
                    </h2>
                    <p class="text-xs text-base-content/65">(t!(language_hint))</p>
                    <form action="/locale" method="post" class="mt-3 grid grid-cols-2 gap-2">
                        <button
                            type="submit"
                            name="locale"
                            value="fr"
                            class=(if is_fr {
                                "flex cursor-pointer items-center justify-center rounded-[3px] border border-primary bg-accent px-3 py-2.5 text-sm font-medium"
                            } else {
                                "flex cursor-pointer items-center justify-center rounded-[3px] border border-(--color-border) bg-base-100 px-3 py-2.5 text-sm hover:border-(--color-border-strong)"
                            })
                        >
                            "Français"
                        </button>
                        <button
                            type="submit"
                            name="locale"
                            value="en"
                            class=(if !is_fr {
                                "flex cursor-pointer items-center justify-center rounded-[3px] border border-primary bg-accent px-3 py-2.5 text-sm font-medium"
                            } else {
                                "flex cursor-pointer items-center justify-center rounded-[3px] border border-(--color-border) bg-base-100 px-3 py-2.5 text-sm hover:border-(--color-border-strong)"
                            })
                        >
                            "English"
                        </button>
                    </form>
                </section>

                <section class="border-t border-(--color-border) pt-5">
                    <h2 class="mb-1 font-mono text-xs font-medium uppercase tracking-wider text-base-content/70">
                        (t!(theme))
                    </h2>
                    <p class="text-xs text-base-content/65">(t!(theme_hint))</p>
                    <div class="mt-3 grid grid-cols-3 gap-2">
                        <button
                            type="button"
                            data-set-theme="system"
                            class="flex cursor-pointer items-center justify-center gap-2 rounded-[3px] border border-(--color-border) bg-base-100 px-3 py-2.5 text-sm hover:border-(--color-border-strong) [[data-theme-source=system]_&]:border-primary [[data-theme-source=system]_&]:bg-accent [[data-theme-source=system]_&]:font-medium"
                        >
                            (t!(theme_system))
                        </button>
                        <button
                            type="button"
                            data-set-theme="light"
                            class="flex cursor-pointer items-center justify-center gap-2 rounded-[3px] border border-(--color-border) bg-base-100 px-3 py-2.5 text-sm hover:border-(--color-border-strong) [[data-theme-source=user][data-theme=light]_&]:border-primary [[data-theme-source=user][data-theme=light]_&]:bg-accent [[data-theme-source=user][data-theme=light]_&]:font-medium"
                        >
                            (t!(theme_light))
                        </button>
                        <button
                            type="button"
                            data-set-theme="dark"
                            class="flex cursor-pointer items-center justify-center gap-2 rounded-[3px] border border-(--color-border) bg-base-100 px-3 py-2.5 text-sm hover:border-(--color-border-strong) [[data-theme-source=user][data-theme=dark]_&]:border-primary [[data-theme-source=user][data-theme=dark]_&]:bg-accent [[data-theme-source=user][data-theme=dark]_&]:font-medium"
                        >
                            (t!(theme_dark))
                        </button>
                    </div>
                </section>

                <section class="border-t border-(--color-border) pt-5">
                    <h2 class="mb-1 font-mono text-xs font-medium uppercase tracking-wider text-base-content/70">
                        (t!(palette))
                    </h2>
                    <p class="text-xs text-base-content/65">(t!(palette_hint))</p>
                    <div class="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2">
                        <button
                            type="button"
                            data-set-palette="braun"
                            class="flex cursor-pointer items-center justify-start gap-2 rounded-[3px] border border-(--color-border) bg-base-100 px-3.5 py-2.5 text-sm hover:border-(--color-border-strong) [[data-palette=braun]_&]:border-primary [[data-palette=braun]_&]:bg-accent [[data-palette=braun]_&]:font-medium"
                        >
                            <span class="flex items-center gap-1" aria-hidden="true">
                                <span class="size-3.5 rounded-[2px] border border-black/15 bg-[#e4e4de]"></span>
                                <span class="size-3.5 rounded-[2px] border border-black/15 bg-[#c24115]"></span>
                            </span>
                            <span>(t!(palette_braun))</span>
                        </button>
                        <button
                            type="button"
                            data-set-palette="prune"
                            class="flex cursor-pointer items-center justify-start gap-2 rounded-[3px] border border-(--color-border) bg-base-100 px-3.5 py-2.5 text-sm hover:border-(--color-border-strong) [[data-palette=prune]_&]:border-primary [[data-palette=prune]_&]:bg-accent [[data-palette=prune]_&]:font-medium"
                        >
                            <span class="flex items-center gap-1" aria-hidden="true">
                                <span class="size-3.5 rounded-[2px] border border-black/15 bg-[#e6e4ec]"></span>
                                <span class="size-3.5 rounded-[2px] border border-black/15 bg-[#250e51]"></span>
                                <span class="size-3.5 rounded-[2px] border border-black/15 bg-[#dacff3]"></span>
                            </span>
                            <span>(t!(palette_prune))</span>
                        </button>
                    </div>
                </section>

                <section class="border-t border-(--color-border) pt-5">
                    <h2 class="mb-1 font-mono text-xs font-medium uppercase tracking-wider text-base-content/70">
                        (t!(document_layout))
                    </h2>
                    <p class="text-xs text-base-content/65">(t!(layout_hint))</p>
                    <div class="mt-3 grid grid-cols-1 gap-2 sm:grid-cols-2">
                        <button
                            type="button"
                            data-set-layout="sheet"
                            class="flex cursor-pointer items-center justify-start gap-2 rounded-[3px] border border-(--color-border) bg-base-100 px-3.5 py-2.5 text-sm hover:border-(--color-border-strong) [[data-layout=sheet]_&]:border-primary [[data-layout=sheet]_&]:bg-accent [[data-layout=sheet]_&]:font-medium"
                        >
                            (t!(layout_sheet))
                        </button>
                        <button
                            type="button"
                            data-set-layout="full"
                            class="flex cursor-pointer items-center justify-start gap-2 rounded-[3px] border border-(--color-border) bg-base-100 px-3.5 py-2.5 text-sm hover:border-(--color-border-strong) [[data-layout=full]_&]:border-primary [[data-layout=full]_&]:bg-accent [[data-layout=full]_&]:font-medium"
                        >
                            (t!(layout_full))
                        </button>
                    </div>
                </section>

                <section class="border-t border-(--color-border) pt-5">
                    <h2 class="mb-1 font-mono text-xs font-medium uppercase tracking-wider text-base-content/70">
                        (t!(account))
                    </h2>
                    <div class="mt-2 flex flex-wrap items-center justify-between gap-3">
                        <div class="min-w-0">
                            <p class="font-mono text-xs text-base-content/65">(t!(email))</p>
                            <p class="truncate text-sm font-medium">(user.email)</p>
                        </div>
                        <form method="post" action="/sign-out">
                            <button id="sign-out" type="submit" class="pad-btn pad-btn-sm pad-btn-error">
                                (t!(sign_out))
                            </button>
                        </form>
                    </div>
                </section>
            </div>
        </main>
    })
}
