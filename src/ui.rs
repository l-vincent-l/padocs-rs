use topcoat::{
    Result,
    context::Cx,
    l10n::locale,
    view::{Child, View, component, view},
};

use crate::{
    domain::{accounts::User, tags::Tag},
    t,
};

#[component]
pub async fn logo(
    cx: &Cx,
    #[default] signed_in: bool,
    #[default] current: bool,
    #[default] compact: bool,
) -> Result<impl View> {
    let label = if signed_in {
        t!(documents).resolve(cx).into_owned()
    } else {
        "Padocs".to_string()
    };
    let label_class = if compact {
        "text-sm font-semibold tracking-tight decoration-dotted underline-offset-4 group-hover:underline max-sm:hidden"
    } else {
        "text-sm font-semibold tracking-tight decoration-dotted underline-offset-4 group-hover:underline"
    };

    Ok(view! {
        <a
            id="documents-link"
            href="/documents"
            aria-current=(current.then_some("page"))
            aria-label=(&label)
            class="group flex min-w-0 shrink-0 items-center gap-2 rounded-[3px] text-base-content no-underline"
        >
            <span
                aria-hidden="true"
                class="flex size-7 shrink-0 items-center justify-center rounded-[3px] bg-(--color-brand-bg) font-pixel text-sm uppercase text-(--color-brand-fg) transition-opacity group-hover:opacity-90"
            >
                "P"
            </span>
            if !current {
                <span aria-hidden="true" class=(label_class)>
                    (&label)
                </span>
            }
        </a>
    })
}

#[component]
pub async fn locale_switch(cx: &Cx) -> Result<impl View> {
    let cur = locale(cx).id().to_string();
    let is_fr = cur.starts_with("fr");
    Ok(view! {
        <form
            id="locale-switch"
            action="/locale"
            method="post"
            class="flex overflow-hidden rounded-[3px] border border-(--color-border-strong) bg-base-100 font-mono text-xs"
            aria-label=(t!(language))
        >
            <button
                type="submit"
                name="locale"
                value="fr"
                lang="fr"
                title="Français"
                aria-pressed=(if is_fr { "true" } else { "false" })
                class=(if is_fr {
                    "cursor-pointer px-1.5 py-1 font-medium bg-base-300 text-base-content"
                } else {
                    "cursor-pointer px-1.5 py-1 font-medium text-base-content/65 hover:bg-base-200 hover:text-base-content"
                })
            >
                "FR"
            </button>
            <button
                type="submit"
                name="locale"
                value="en"
                lang="en"
                title="English"
                aria-pressed=(if !is_fr { "true" } else { "false" })
                class=(if !is_fr {
                    "cursor-pointer px-1.5 py-1 font-medium bg-base-300 text-base-content"
                } else {
                    "cursor-pointer px-1.5 py-1 font-medium text-base-content/65 hover:bg-base-200 hover:text-base-content"
                })
            >
                "EN"
            </button>
        </form>
    })
}

#[component]
pub async fn theme_toggle(cx: &Cx) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        <div class="flex items-center overflow-hidden rounded-[3px] border border-(--color-border-strong) bg-base-100 font-mono text-xs">
            <button
                type="button"
                data-set-theme="system"
                title=(t!(theme_system))
                class="cursor-pointer px-2 py-1 hover:bg-base-200 [[data-theme-source=system]_&]:bg-base-300"
            >
                "Auto"
            </button>
            <button
                type="button"
                data-set-theme="light"
                title=(t!(theme_light))
                class="cursor-pointer px-2 py-1 hover:bg-base-200 [[data-theme-source=user][data-theme=light]_&]:bg-base-300"
            >
                "☀"
            </button>
            <button
                type="button"
                data-set-theme="dark"
                title=(t!(theme_dark))
                class="cursor-pointer px-2 py-1 hover:bg-base-200 [[data-theme-source=user][data-theme=dark]_&]:bg-base-300"
            >
                "☾"
            </button>
        </div>
    })
}

#[component]
pub async fn app_header(
    cx: &Cx,
    #[default] user: Option<User>,
    #[default] documents_page: bool,
    #[default] sign_in_link: bool,
    #[default] return_to: Option<String>,
) -> Result<impl View> {
    let pref_href = match return_to {
        Some(ref rt) => format!("/preferences?return_to={}", url_encode(rt)),
        None => "/preferences".to_string(),
    };
    Ok(view! {
        <header class="flex h-12 min-h-12 items-center justify-between border-b border-(--color-border) bg-(--color-chrome) px-2.5 sm:px-3.5">
            <div class="flex items-center">
                logo(signed_in: user.is_some(), current: documents_page)
            </div>
            <div class="flex items-center gap-3 text-sm sm:gap-4">
                if let Some(u) = user {
                    <a
                        id="header-preferences-link"
                        href=(pref_href)
                        title=(t!(preferences))
                        class="flex items-center gap-1.5 text-base-content no-underline hover:underline"
                    >
                        <span class="hidden sm:inline">(&u.email)</span>
                        <span class="flex size-7 items-center justify-center rounded-full bg-base-content font-mono text-[11px] font-medium uppercase text-base-100">
                            (first_initial(&u.email))
                        </span>
                    </a>
                } else {
                    if sign_in_link {
                        <a href="/sign-in" class="underline hover:decoration-dotted">
                            (t!(sign_in))
                        </a>
                    }
                    locale_switch()
                    theme_toggle()
                }
            </div>
        </header>
    })
}

#[component]
pub async fn tag_chip(cx: &Cx, tag: Tag, #[default] child: Child<'_>) -> Result<impl View> {
    let _ = cx;
    Ok(view! {
        <span class="tag" data-color=(tag.color)>
            <span>(tag.label)</span>
            (child)
        </span>
    })
}

pub fn first_initial(email: &str) -> String {
    email
        .chars()
        .next()
        .map(|c| c.to_uppercase().to_string())
        .unwrap_or_else(|| "?".to_string())
}

pub fn format_utc_short(iso: &str) -> String {
    if let Ok(ts) = iso.parse::<jiff::Timestamp>() {
        ts.strftime("%Y-%m-%d %H:%M").to_string()
    } else {
        iso.chars().take(16).collect()
    }
}

pub fn url_encode(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for b in s.bytes() {
        if b.is_ascii_alphanumeric() || matches!(b, b'-' | b'_' | b'.' | b'~' | b'/') {
            out.push(b as char);
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}
