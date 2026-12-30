pub mod mailbox {
    use topcoat::{
        Result,
        context::Cx,
        router::page,
        view::{View, view},
    };

    use crate::{auth::db, domain::accounts, ui::app_header};

    #[page]
    pub async fn show(cx: &Cx) -> Result<impl View> {
        let emails = accounts::list_dev_emails(db(cx))?;
        Ok(view! {
            app_header(sign_in_link: true)
            <main class="mx-auto max-w-3xl px-4 py-8">
                <h1 class="text-xl font-semibold">"Dev Mailbox"</h1>
                <p class="mt-1 text-xs text-base-content/65">
                    "Emails sent locally (magic links, confirmations, password resets)."
                </p>
                <div class="mt-4 space-y-3">
                    if emails.is_empty() {
                        <p class="rounded-[3px] border border-(--color-border) bg-base-100 p-4 text-sm text-base-content/65">
                            "No emails sent yet."
                        </p>
                    }
                    for mail in emails {
                        <article class="rounded-[3px] border border-(--color-border-strong) bg-base-100 p-4 shadow-sheet">
                            <div class="flex items-center justify-between gap-2 font-mono text-xs text-base-content/65">
                                <span>"To: " (mail.recipient)</span>
                                <span>(mail.created_at)</span>
                            </div>
                            <h2 class="mt-1 text-sm font-semibold">(mail.subject)</h2>
                            <pre class="mt-2 whitespace-pre-wrap rounded-[2px] bg-(--color-surface-subtle) p-2.5 font-mono text-xs">
                                (mail.body)
                            </pre>
                        </article>
                    }
                </div>
            </main>
        })
    }
}
