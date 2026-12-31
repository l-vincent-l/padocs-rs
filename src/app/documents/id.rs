use base64::{Engine as _, engine::general_purpose::STANDARD as BASE64};
use serde::{Deserialize, Serialize};
use topcoat::{
    Result,
    context::Cx,
    l10n::locale,
    router::{
        BodyLimit, HeaderMap, HeaderValue, StatusCode,
        content::{Form, Json},
        error::{SeeOther, bad_request, forbidden, not_found, see_other, unauthorized},
        module_param, page, path_param,
        request::{Bytes, headers},
        route,
    },
    runtime::{Event, Signal, procedure, shard, signal},
    view::{View, view},
};

use crate::{
    app::{BLOCKNOTE_CSS, BLOCKNOTE_JS},
    auth::{current_user, db, hub, require_user},
    domain::{
        accounts, documents, export, files, history,
        policy::{Action, Role},
        search::{self, SnippetSegment},
        sharing, tags, trash, tree,
    },
    t,
    ui::{first_initial, format_utc_short, logo, tag_chip, url_encode},
};

module_param!(pub id);

#[page]
pub async fn show(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let doc_id = id(cx).to_string();

    let Some(doc) = documents::get_document(db(cx), &user.id, &doc_id)? else {
        return Err(not_found().into());
    };
    let _ = documents::record_visit(db(cx), &user.id, &doc_id);

    let can_edit = doc.role.can(Action::Write);
    let can_share = doc.role.can(Action::Share);
    let can_move_to_root = doc.owner_id == user.id && doc.parent_id.is_some();

    let ancestors = tree::list_ancestors(db(cx), &user.id, &doc)?;
    let children = tree::list_children(db(cx), &user.id, &doc.id, doc.role)?;
    let root_doc = ancestors.first().cloned().unwrap_or_else(|| doc.clone());
    let tree_nodes = tree::list_subtree(db(cx), &user.id, &root_doc.id)?;
    let move_dests = if can_share {
        tree::move_destinations(db(cx), &user.id, &doc)?
    } else {
        Vec::new()
    };

    let untitled = t!(untitled).resolve(cx).into_owned();
    let editor_placeholder = t!(editor_placeholder).resolve(cx).into_owned();
    let display_title = doc.title.clone().unwrap_or_else(|| untitled.clone());
    let return_to_pref = format!(
        "/preferences?return_to={}",
        url_encode(&format!("/documents/{}", doc.id))
    );

    // Topcoat reactive signals for menus, modals, and drawers (zero JS frameworks!)
    let actions_open = signal(cx, || false);
    let share_open = signal(cx, || false);
    let move_open = signal(cx, || false);
    let history_open = signal(cx, || false);
    let search_open = signal(cx, || false);
    let preview_version_id = signal(cx, || 0i64);
    let preview_version_at = signal(cx, String::new);

    let doc_id_for_search = doc.id.clone();
    let root_id_for_search = root_doc.id.clone();
    let root_title_for_search = root_doc
        .title
        .clone()
        .unwrap_or_else(|| untitled.clone());
    let doc_id_for_share = doc.id.clone();
    let doc_id_for_history = doc.id.clone();
    let doc_id_for_tags = doc.id.clone();
    let sub_doc_action = format!("/documents/{}/sub-document", doc.id);
    let trash_action = format!("/documents/{}/trash", doc.id);
    let move_action = format!("/documents/{}/move", doc.id);
    let export_pdf = format!("/documents/{}/export/pdf", doc.id);
    let export_docx = format!("/documents/{}/export/docx", doc.id);
    let export_md = format!("/documents/{}/export/md", doc.id);
    let export_typ = format!("/documents/{}/export/typ", doc.id);

    Ok(view! {
        <link rel="stylesheet" href=(BLOCKNOTE_CSS)>
        <script type="module" src=(BLOCKNOTE_JS)></script>
        <div id="workspace" class="group/workspace flex min-h-dvh flex-col bg-(--color-chrome)">
            // Top bar
            <header
                id="document-top-bar"
                class="sticky top-0 z-20 flex h-12 shrink-0 items-center justify-between gap-2 border-b border-(--color-border) bg-(--color-chrome) px-2.5 sm:px-3.5"
            >
                <div class="flex min-w-0 flex-1 items-center gap-1.5">
                    logo(signed_in: true, compact: true)
                    <span class="hidden text-base-content/50 sm:inline">"›"</span>

                    // Breadcrumb
                    <nav
                        id="breadcrumb"
                        aria-label="Breadcrumb"
                        class="flex min-w-0 flex-initial items-center gap-1 overflow-x-auto text-[12.5px] text-base-content/65 [scrollbar-width:none]"
                    >
                        for anc in &ancestors {
                            let anc_href = format!("/documents/{}", anc.id);
                            <a
                                href=(anc_href)
                                class="max-w-40 shrink-0 truncate rounded-[3px] px-1.5 py-1 text-base-content/75 no-underline hover:bg-base-300 hover:text-base-content"
                            >
                                (anc.title.as_deref().unwrap_or(&untitled))
                            </a>
                            <span class="shrink-0 opacity-50">"›"</span>
                        }
                        <span
                            id="breadcrumb-current"
                            aria-current="page"
                            class="max-w-48 truncate px-1.5 py-1 font-medium text-base-content lg:max-w-80"
                        >
                            (&display_title)
                        </span>

                        if !children.is_empty() {
                            <button
                                type="button"
                                data-tree-open=""
                                class="ml-1 flex h-6 shrink-0 cursor-pointer items-center gap-1 rounded-[3px] px-1.5 font-mono text-[11px] hover:bg-base-300 hover:text-base-content"
                                title=(t!(show_in_tree))
                            >
                                "› " (children.len())
                            </button>
                        }
                        if can_edit {
                            <form method="post" action=(&sub_doc_action) class="inline-flex">
                                <button
                                    type="submit"
                                    title=(t!(new_sub_document))
                                    aria-label=(t!(new_sub_document))
                                    class="flex h-6 shrink-0 cursor-pointer items-center justify-center rounded-[3px] px-1.5 text-xs hover:bg-base-300 hover:text-base-content"
                                >
                                    "+"
                                </button>
                            </form>
                        }
                    </nav>

                    // Live Sync Status Pill + Last Update Tooltip
                    <div class="group/sync relative inline-flex shrink-0">
                        <button
                            id="sync-pill"
                            type="button"
                            data-sync-indicator=""
                            data-state="syncing"
                            @click=$(|_e| history_open.set(!history_open.get()))
                            class="group/state inline-flex h-7 cursor-pointer items-center gap-1.5 rounded-[3px] px-1.5 text-[12px] whitespace-nowrap text-base-content/65 hover:text-base-content hover:underline"
                        >
                            <span
                                class="size-1.5 shrink-0 rounded-full bg-success group-data-[state=syncing]/state:bg-base-content/45 group-data-[state=offline]/state:bg-warning group-data-[state=server-down]/state:bg-error"
                                aria-hidden="true"
                            ></span>
                            <span class="hidden md:inline">
                                <span class="hidden group-data-[state=synced]/state:inline">(t!(synced))</span>
                                <span class="hidden group-data-[state=syncing]/state:inline">(t!(syncing))</span>
                                <span class="hidden group-data-[state=offline]/state:inline">(t!(offline))</span>
                                <span class="hidden group-data-[state=server-down]/state:inline">(t!(server_down))</span>
                            </span>
                        </button>
                        <div class="pointer-events-none absolute top-full left-0 z-40 hidden pt-1.5 group-hover/sync:block">
                            <div class="w-max min-w-48 rounded-[3px] border border-(--color-border-strong) bg-base-100 px-3 py-2 text-left shadow-pop">
                                <span class="block font-mono text-[10px] uppercase tracking-wider text-base-content/65">
                                    (t!(last_update))
                                </span>
                                <span id="last-update-time" class="mt-0.5 block font-mono text-xs tabular-nums">
                                    (format_utc_short(&doc.updated_at)) " UTC"
                                </span>
                            </div>
                        </div>
                    </div>
                </div>

                <div class="flex shrink-0 items-center gap-2">
                    // Tree toggle button
                    <button
                        type="button"
                        data-tree-toggle=""
                        title="Document tree (Ctrl+\\)"
                        class="inline-flex size-7 cursor-pointer items-center justify-center rounded-[3px] font-mono text-xs text-base-content/75 hover:bg-base-300 hover:text-base-content"
                    >
                        "☰"
                    </button>

                    // Quick search button (Ctrl+K)
                    <button
                        id="search-button"
                        type="button"
                        @click=$(|_e| search_open.set(!search_open.get()))
                        title="Search (Ctrl+K)"
                        class="inline-flex size-7 cursor-pointer items-center justify-center rounded-[3px] text-base-content/75 hover:bg-base-300 hover:text-base-content"
                    >
                        "⌕"
                    </button>

                    <span class="hidden h-4 w-px bg-(--color-border-strong) sm:block" aria-hidden="true"></span>

                    // Live viewers populated via WebSocket
                    <ul id="viewers" class="hidden -space-x-1 sm:flex"></ul>

                    // Share button (owners only)
                    if can_share {
                        <button
                            id="share-button"
                            type="button"
                            @click=$(|_e| share_open.set(true))
                            class="pad-btn pad-btn-primary pad-btn-sm"
                        >
                            (t!(share))
                        </button>
                    }

                    // Actions menu (...)
                    <div class="relative">
                        <button
                            id="document-actions-button"
                            type="button"
                            @click=$(|_e| actions_open.set(!actions_open.get()))
                            aria-label=(t!(actions))
                            class="inline-flex size-7 cursor-pointer items-center justify-center rounded-[3px] border border-(--color-border) bg-base-100 text-sm hover:border-(--color-border-strong)"
                        >
                            "⋯"
                        </button>
                        <div
                            :hidden=$(!actions_open.get())
                            class="absolute right-0 top-full z-40 mt-1.5 w-56 rounded-[4px] border border-(--color-border-strong) bg-base-100 p-1 text-[13px] shadow-pop"
                        >
                            if can_edit {
                                <form method="post" action=(&sub_doc_action)>
                                    <button
                                        type="submit"
                                        class="flex w-full cursor-pointer items-center gap-2 rounded-[3px] px-2.5 py-1.5 text-left hover:bg-base-200"
                                    >
                                        "+ " (t!(new_sub_document))
                                    </button>
                                </form>
                            }
                            if can_share {
                                <button
                                    type="button"
                                    @click=$(|_e| { actions_open.set(false); move_open.set(true); })
                                    class="flex w-full cursor-pointer items-center gap-2 rounded-[3px] px-2.5 py-1.5 text-left hover:bg-base-200"
                                >
                                    "⇄ " (t!(move_to))
                                </button>
                            }
                            <button
                                type="button"
                                @click=$(|_e| { actions_open.set(false); history_open.set(true); })
                                class="flex w-full cursor-pointer items-center gap-2 rounded-[3px] px-2.5 py-1.5 text-left hover:bg-base-200"
                            >
                                "◷ " (t!(history))
                            </button>

                            <div class="my-1 h-px bg-(--color-border)"></div>
                            <p class="px-2.5 pt-1 pb-0.5 font-mono text-[10.5px] uppercase tracking-wider text-base-content/60">
                                (t!(export_as))
                            </p>
                            <a href=(export_pdf) download="" class="block rounded-[3px] px-2.5 py-1.5 text-base-content no-underline hover:bg-base-200">
                                "PDF (.pdf)"
                            </a>
                            <a href=(export_docx) download="" class="block rounded-[3px] px-2.5 py-1.5 text-base-content no-underline hover:bg-base-200">
                                "Word (.docx)"
                            </a>
                            <a href=(export_md) download="" class="block rounded-[3px] px-2.5 py-1.5 text-base-content no-underline hover:bg-base-200">
                                "Markdown (.md)"
                            </a>
                            <a href=(export_typ) download="" class="block rounded-[3px] px-2.5 py-1.5 text-base-content no-underline hover:bg-base-200">
                                "Typst (.typ)"
                            </a>

                            if can_share {
                                <div class="my-1 h-px bg-(--color-border)"></div>
                                <form method="post" action=(&trash_action)>
                                    <button
                                        type="submit"
                                        class="flex w-full cursor-pointer items-center gap-2 rounded-[3px] px-2.5 py-1.5 text-left text-error hover:bg-error/10"
                                    >
                                        "✕ " (t!(put_in_trash))
                                    </button>
                                </form>
                            }
                        </div>
                    </div>

                    // Account avatar -> Preferences
                    <a
                        id="account-link"
                        href=(return_to_pref)
                        title=(&user.email)
                        class="flex size-7 shrink-0 items-center justify-center rounded-full bg-base-content font-mono text-[11px] font-medium uppercase text-base-100 no-underline"
                    >
                        (first_initial(&user.email))
                    </a>
                </div>
            </header>

            // Workspace body: Tree sidebar + Document sheet + Optional History drawer
            <div class="flex min-w-0 flex-1">
                // Mobile backdrop for tree
                <button
                    id="tree-backdrop"
                    type="button"
                    data-tree-toggle=""
                    aria-hidden="true"
                    class="fixed inset-x-0 top-12 bottom-0 z-30 hidden bg-black/30 group-data-[tree-open]/workspace:block lg:hidden!"
                ></button>

                // Collapsible document tree panel
                <aside
                    id="tree-panel"
                    class="hidden flex-col border-r border-(--color-border) bg-(--color-chrome) group-data-[tree-open]/workspace:flex max-lg:fixed max-lg:top-12 max-lg:bottom-0 max-lg:left-0 max-lg:z-40 max-lg:w-72 max-lg:shadow-pop lg:sticky lg:top-12 lg:h-[calc(100dvh-3rem)] lg:w-72 lg:shrink-0"
                >
                    <div class="flex h-10 shrink-0 items-center justify-between px-3 pt-1">
                        <h2 class="font-mono text-[10.5px] uppercase tracking-wider text-base-content/70">
                            (t!(document_tree))
                        </h2>
                        <button
                            type="button"
                            data-tree-toggle=""
                            class="flex size-6 cursor-pointer items-center justify-center rounded-[3px] text-base-content/70 hover:bg-base-300"
                        >
                            "×"
                        </button>
                    </div>
                    <div id="documents-tree" class="min-h-0 flex-1 overflow-y-auto px-2 pb-4">
                        <ul class="space-y-0.5">
                            for node in &tree_nodes {
                                let is_active = node.doc.id == doc.id;
                                let row_href = format!("/documents/{}", node.doc.id);
                                let sub_href = format!("/documents/{}/sub-document", node.doc.id);
                                let pad_left = format!("padding-left: {}px;", 8 + node.depth * 14);
                                let draggable = node.doc.role.can(Action::Share) || node.depth > 0;
                                <li>
                                    <div
                                        data-document-row=""
                                        data-document-id=(&node.doc.id)
                                        draggable=(if draggable { "true" } else { "false" })
                                        style=(pad_left)
                                        class=(if is_active {
                                            "group flex items-center justify-between gap-1 rounded-[3px] border border-(--color-border) bg-base-100 py-1 pr-1.5 text-[13px] font-medium text-base-content"
                                        } else {
                                            "group flex items-center justify-between gap-1 rounded-[3px] border border-transparent py-1 pr-1.5 text-[13px] text-base-content/75 hover:bg-base-300 hover:text-base-content"
                                        })
                                    >
                                        <a href=(row_href) class="flex min-w-0 flex-1 items-center gap-1.5 no-underline text-inherit">
                                            <span
                                                class=(if is_active {
                                                    "size-1.5 shrink-0 rounded-full bg-primary"
                                                } else {
                                                    "size-1.5 shrink-0 rounded-full bg-(--color-border-strong)"
                                                })
                                            ></span>
                                            <span class="truncate">
                                                (node.doc.title.as_deref().unwrap_or(&untitled))
                                            </span>
                                        </a>
                                        if node.doc.role.can(Action::Write) {
                                            <form method="post" action=(sub_href) class="inline-flex">
                                                <button
                                                    type="submit"
                                                    title=(t!(new_sub_document))
                                                    class="flex size-5 cursor-pointer items-center justify-center rounded-[2px] opacity-0 group-hover:opacity-75 hover:bg-base-300 hover:opacity-100"
                                                >
                                                    "+"
                                                </button>
                                            </form>
                                        }
                                    </div>
                                </li>
                            }
                        </ul>
                    </div>
                </aside>

                // Document sheet stage
                <div class="doc-stage flex min-w-0 flex-1 flex-col">
                    <div class="doc-sheet flex flex-1 flex-col">
                        // Version preview banner (shown when inspecting a historical version)
                        <div
                            id="version-banner"
                            :hidden=$(preview_version_id.get() == 0i64)
                            class="sticky top-12 z-10 mx-4 mt-4 flex flex-wrap items-center gap-3 rounded-[3px] border border-(--color-border-strong) bg-(--color-surface-subtle) px-3.5 py-2 text-xs shadow-pop lg:mx-[54px]"
                        >
                            <span class="min-w-0 flex-1 font-mono">
                                "Version: " $(preview_version_at.get()) " UTC — read only"
                            </span>
                            if can_edit {
                                <button
                                    type="button"
                                    @click=$(|_e| {
                                        preview_version_id.set(0i64);
                                        raw!("window.dispatchEvent(new CustomEvent('padocs:restore-preview'));");
                                    })
                                    class="pad-btn pad-btn-primary pad-btn-sm"
                                >
                                    (t!(restore_version))
                                </button>
                            }
                            <button
                                type="button"
                                @click=$(|_e| {
                                    preview_version_id.set(0i64);
                                    raw!("window.dispatchEvent(new CustomEvent('padocs:leave-preview'));");
                                })
                                class="pad-btn pad-btn-ghost pad-btn-sm"
                            >
                                (t!(back_to_document))
                            </button>
                        </div>

                        // Document Title & Tags
                        <div class="document-header mx-auto w-full max-w-(--reading-width) px-4 pt-6 sm:px-[54px] sm:pt-10">
                            <textarea
                                id="document-title"
                                rows="1"
                                placeholder=(&untitled)
                                data-document-id=(&doc.id)
                                autocomplete="off"
                                spellcheck="false"
                                readonly=(!can_edit)
                                class="block w-full resize-none overflow-hidden bg-transparent text-[26px] font-semibold leading-tight tracking-tight text-(--color-document) outline-none placeholder:text-base-content/40 sm:text-[34px]"
                            >(doc.title.as_deref().unwrap_or(""))</textarea>

                            // Inline reactive Tags shard
                            <div class="mt-3 flex flex-wrap items-center gap-1.5">
                                document_tags_shard(doc_id: doc_id_for_tags, can_edit: can_edit)
                            </div>
                        </div>

                        // BlockNoteJS collaborative editor (synced via native Yjs WebSocket)
                        <div
                            id=(format!("document-editor-{}", doc.id))
                            data-padocs-editor=""
                            data-document-id=(&doc.id)
                            data-user-id=(&user.id)
                            data-user-name=(&user.email)
                            data-editable=(if can_edit { "true" } else { "false" })
                            data-placeholder=(&editor_placeholder)
                            class="w-full flex-1 pt-2 pb-20"
                        >
                            <div data-skeleton="" class="mx-auto flex w-full max-w-(--reading-width) flex-col gap-3 px-4 py-4 animate-pulse sm:px-[54px]">
                                <div class="h-4 w-3/4 rounded-[2px] bg-base-300"></div>
                                <div class="h-4 w-full rounded-[2px] bg-base-300"></div>
                                <div class="h-4 w-5/6 rounded-[2px] bg-base-300"></div>
                                <div class="h-4 w-2/5 rounded-[2px] bg-base-300"></div>
                            </div>
                            <div data-editor="" hidden=""></div>

                            // Offline / Server down bottom toast
                            <div
                                data-sync-status=""
                                data-state="hidden"
                                role="status"
                                aria-live="polite"
                                class="group pointer-events-none fixed bottom-5 left-1/2 z-30 -translate-x-1/2 rounded-[3px] border border-(--color-border-strong) bg-base-100 px-3.5 py-2 font-mono text-xs font-medium shadow-pop transition duration-200 data-[state=hidden]:opacity-0 data-[state=offline]:border-warning data-[state=offline]:bg-warning data-[state=offline]:text-warning-content data-[state=server-down]:border-error data-[state=server-down]:bg-error data-[state=server-down]:text-error-content"
                            >
                                <span class="hidden group-data-[state=offline]:inline">(t!(offline_toast))</span>
                                <span class="hidden group-data-[state=server-down]:inline">(t!(server_down_toast))</span>
                            </div>
                        </div>
                    </div>
                </div>
            </div>

            // Quick Search Modal (Ctrl+K)
            <div
                :hidden=$(!search_open.get())
                class="fixed inset-0 z-50 flex items-start justify-center bg-black/40 p-4 pt-16"
            >
                <div class="w-full max-w-2xl overflow-hidden rounded-[4px] border border-(--color-border-strong) bg-base-100 shadow-pop">
                    quick_search_shard(
                        open: $(search_open.get()),
                        search_open: search_open,
                        current_doc_id: doc_id_for_search,
                        root_id: root_id_for_search,
                        root_title: root_title_for_search,
                    )
                </div>
            </div>

            // Share Modal (owners only)
            if can_share {
                <div
                    :hidden=$(!share_open.get())
                    class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
                >
                    <section class="w-full max-w-2xl rounded-[4px] border border-(--color-border-strong) bg-base-100 p-5 shadow-pop sm:p-6">
                        <div class="flex items-start justify-between gap-4">
                            <div>
                                <h2 class="font-mono text-xs font-medium uppercase tracking-wider">(t!(share_title))</h2>
                                <p class="mt-0.5 text-xs text-base-content/65">(t!(share_hint))</p>
                            </div>
                            <button
                                type="button"
                                @click=$(|_e| share_open.set(false))
                                class="pad-btn pad-btn-ghost pad-btn-sm"
                            >
                                "×"
                            </button>
                        </div>
                        share_panel_shard(doc_id: doc_id_for_share, open: $(share_open.get()))
                    </section>
                </div>
            }

            // Move Modal (owners only)
            if can_share {
                <div
                    :hidden=$(!move_open.get())
                    class="fixed inset-0 z-50 flex items-center justify-center bg-black/40 p-4"
                >
                    <section class="w-full max-w-lg rounded-[4px] border border-(--color-border-strong) bg-base-100 p-5 shadow-pop sm:p-6">
                        <div class="flex items-start justify-between gap-4">
                            <div class="min-w-0">
                                <h2 class="font-mono text-xs font-medium uppercase tracking-wider">(t!(move_to))</h2>
                                <p class="mt-0.5 truncate text-xs text-base-content/65">
                                    (t!(move_hint, title: display_title.clone()))
                                </p>
                            </div>
                            <button
                                type="button"
                                @click=$(|_e| move_open.set(false))
                                class="pad-btn pad-btn-ghost pad-btn-sm"
                            >
                                "×"
                            </button>
                        </div>
                        <ul class="mt-3 max-h-80 divide-y divide-(--color-border) overflow-y-auto">
                            if can_move_to_root {
                                <li>
                                    <form method="post" action=(&move_action)>
                                        <input type="hidden" name="parent_id" value="">
                                        <button type="submit" class="flex w-full cursor-pointer items-center gap-2 rounded-[3px] px-2 py-2 text-left text-sm font-medium hover:bg-base-200">
                                            "↖ " (t!(root_label))
                                        </button>
                                    </form>
                                </li>
                            }
                            for (dest, path) in &move_dests {
                                <li>
                                    <form method="post" action=(&move_action)>
                                        <input type="hidden" name="parent_id" value=(&dest.id)>
                                        <button type="submit" class="flex w-full cursor-pointer flex-col rounded-[3px] px-2 py-2 text-left text-sm hover:bg-base-200">
                                            if !path.is_empty() {
                                                <span class="truncate font-mono text-[11px] text-base-content/60">
                                                    (path.join(" / "))
                                                </span>
                                            }
                                            <span class="truncate">(dest.title.as_deref().unwrap_or(&untitled))</span>
                                        </button>
                                    </form>
                                </li>
                            }
                        </ul>
                    </section>
                </div>
            }

            // History Drawer (right side)
            <aside
                id="history-panel"
                :hidden=$(!history_open.get())
                class="fixed inset-y-0 right-0 z-40 flex w-80 max-w-[calc(100vw-2rem)] flex-col border-l border-(--color-border-strong) bg-base-100 shadow-pop"
            >
                <div class="flex items-start justify-between gap-4 border-b border-(--color-border) bg-(--color-surface-subtle) px-4 py-3">
                    <div class="min-w-0">
                        <h2 class="font-mono text-xs font-medium uppercase tracking-wider">(t!(history))</h2>
                        <p class="mt-0.5 text-xs text-base-content/65">(t!(history_hint))</p>
                    </div>
                    <button
                        type="button"
                        @click=$(|_e| history_open.set(false))
                        class="pad-btn pad-btn-ghost pad-btn-sm"
                    >
                        "×"
                    </button>
                </div>
                history_drawer_shard(
                    doc_id: doc_id_for_history,
                    open: $(history_open.get()),
                    preview_version_id: preview_version_id,
                    preview_version_at: preview_version_at,
                )
            </aside>
        </div>
    })
}

// --- Topcoat Shards & Procedures --------------------------------------------

#[shard]
async fn document_tags_shard(cx: &Cx, doc_id: String, can_edit: bool) -> Result<impl View> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let rev = signal(cx, || 0usize);
    let adding = signal(cx, || false);
    let draft = signal(cx, String::new);
    let _ = rev.get();

    let doc_tags = tags::list_document_tags(db(cx), &doc_id)?;
    let suggestions = if can_edit {
        tags::visible_tags(db(cx), &user.id)?
    } else {
        Vec::new()
    };

    let doc_id_add = doc_id.clone();

    Ok(view! {
        <div class="flex flex-wrap items-center gap-1.5">
            #[key(tg.id.clone())]
            for tg in doc_tags {
                let tag_href = format!("/documents?tag={}", tg.id);
                let tid = tg.id.clone();
                let did = doc_id.clone();
                tag_chip(
                    tag: tg.clone(),
                    <a href=(tag_href) class="sr-only">"Filter"</a>
                    if can_edit {
                        <button
                            type="button"
                            @click=$(async |_e| {
                                let ok = remove_tag_proc(did, tid).await;
                                if ok {
                                    rev.increment();
                                }
                            })
                            class="ml-0.5 cursor-pointer opacity-70 hover:opacity-100"
                        >
                            "×"
                        </button>
                    }
                )
            }
            if can_edit {
                <div :hidden=$(adding.get())>
                    <button
                        type="button"
                        @click=$(|_e| adding.set(true))
                        class="inline-flex h-5 cursor-pointer items-center gap-1 rounded-[2px] border border-dashed border-transparent px-1.5 font-mono text-[11px] text-base-content/60 hover:border-(--color-border-strong) hover:bg-(--color-surface-subtle) hover:text-base-content"
                    >
                        "+ " (t!(add_tag))
                    </button>
                </div>
                <div :hidden=$(!adding.get()) class="inline-flex items-center gap-1">
                    <input
                        type="text"
                        list="padocs-tag-suggestions"
                        maxlength="40"
                        placeholder=(t!(new_tag))
                        :value=$(draft.get())
                        @input=$(|e: Event| draft.set(e.target.value))
                        class="h-6 w-32 border-b border-(--color-border-strong) bg-transparent px-1 font-mono text-[11px] outline-none focus:border-primary"
                    >
                    <datalist id="padocs-tag-suggestions">
                        for s in suggestions {
                            <option value=(s.label)></option>
                        }
                    </datalist>
                    <button
                        type="button"
                        @click=$(async |_e| {
                            let label = draft.get();
                            if !label.is_empty() {
                                let ok = add_tag_proc(doc_id_add, label).await;
                                if ok {
                                    draft.set("".to_owned());
                                    adding.set(false);
                                    rev.increment();
                                }
                            }
                        })
                        class="pad-btn pad-btn-sm h-6 px-2 text-[11px]"
                    >
                        "+"
                    </button>
                    <button
                        type="button"
                        @click=$(|_e| {
                            adding.set(false);
                            draft.set("".to_owned());
                        })
                        class="cursor-pointer px-1 text-xs text-base-content/60"
                    >
                        "×"
                    </button>
                </div>
            }
        </div>
    })
}

#[procedure]
async fn add_tag_proc(cx: &Cx, doc_id: String, label: String) -> Result<bool> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    Ok(tags::add_tag(db(cx), &user.id, &doc_id, &label)?.is_some())
}

#[procedure]
async fn remove_tag_proc(cx: &Cx, doc_id: String, tag_id: String) -> Result<bool> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    Ok(tags::remove_tag(db(cx), &user.id, &doc_id, &tag_id)?)
}

#[shard]
async fn quick_search_shard(
    cx: &Cx,
    open: bool,
    search_open: Signal<bool>,
    current_doc_id: String,
    root_id: String,
    root_title: String,
) -> Result<impl View> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let query = signal(cx, String::new);
    let in_tree = signal(cx, || true);
    let untitled = t!(untitled).resolve(cx).into_owned();

    let q_val = query.get();
    let has_query = !q_val.trim().is_empty();
    let (hits, fallback_nodes) = if !open {
        (Vec::new(), Vec::new())
    } else {
        let scoped_root = if in_tree.get() {
            Some(root_id.as_str())
        } else {
            None
        };
        if has_query {
            (
                search::search_documents(db(cx), &user.id, q_val.trim(), None, scoped_root, None)?,
                Vec::new(),
            )
        } else if in_tree.get() {
            (Vec::new(), tree::list_subtree(db(cx), &user.id, &root_id)?)
        } else {
            let (recent, _) = documents::list_documents(db(cx), &user.id, "recent", None, 20)?;
            (
                Vec::new(),
                recent
                    .into_iter()
                    .map(|doc| tree::TreeNode { doc, depth: 0 })
                    .collect(),
            )
        }
    };

    Ok(view! {
        <div>
            if open {
            <div class="flex items-center gap-2 border-b border-(--color-border) px-3.5 py-3">
                <span class="font-mono text-sm text-base-content/55">"⌕"</span>
                if in_tree.get() {
                    <span class="inline-flex max-w-48 shrink-0 items-center gap-1 rounded-[2px] border border-(--color-border-strong) bg-base-200 px-1.5 py-0.5 font-mono text-[11px]">
                        <span class="truncate">(t!(search_in_tree, title: root_title.clone()))</span>
                        <button
                            type="button"
                            @click=$(|_e| in_tree.set(false))
                            class="cursor-pointer opacity-70 hover:opacity-100"
                        >
                            "×"
                        </button>
                    </span>
                }
                <input
                    id="quick-search-input"
                    type="search"
                    placeholder=(t!(search_placeholder))
                    :value=$(query.get())
                    @input=$(|e: Event| query.set(e.target.value))
                    class="min-w-24 flex-1 bg-transparent text-sm outline-none"
                >
                <button
                    type="button"
                    @click=$(|_e| search_open.set(false))
                    class="pad-btn pad-btn-ghost pad-btn-sm"
                >
                    "×"
                </button>
            </div>

            <div class="max-h-96 overflow-y-auto">
                if has_query {
                    if hits.is_empty() {
                        <p class="px-4 py-6 text-center text-sm text-base-content/65">(t!(no_results))</p>
                    } else {
                        <ul class="divide-y divide-(--color-border)">
                            for hit in hits {
                                let href = format!("/documents/{}", hit.document.id);
                                <li>
                                    <a href=(href) class="block px-4 py-2.5 text-sm text-base-content no-underline hover:bg-(--color-surface-subtle)">
                                        <p class="truncate font-medium">(hit.document.title.as_deref().unwrap_or(&untitled))</p>
                                        if !hit.snippet.is_empty() {
                                            <p class="mt-0.5 line-clamp-1 text-xs text-base-content/70">
                                                for seg in hit.snippet {
                                                    match seg {
                                                        SnippetSegment::Plain(s) => { <span>(s)</span> }
                                                        SnippetSegment::Mark(m) => { <mark class="search-mark">(m)</mark> }
                                                    }
                                                }
                                            </p>
                                        }
                                    </a>
                                </li>
                            }
                        </ul>
                    }
                } else {
                    <ul class="divide-y divide-(--color-border)">
                        for node in fallback_nodes {
                            let href = format!("/documents/{}", node.doc.id);
                            let pad = format!("padding-left: {}px;", 16 + node.depth * 14);
                            let is_cur = node.doc.id == current_doc_id;
                            <li>
                                <a
                                    href=(href)
                                    style=(pad)
                                    class=(if is_cur {
                                        "block bg-accent/60 py-2 pr-4 text-sm font-medium text-base-content no-underline"
                                    } else {
                                        "block py-2 pr-4 text-sm text-base-content no-underline hover:bg-(--color-surface-subtle)"
                                    })
                                >
                                    (node.doc.title.as_deref().unwrap_or(&untitled))
                                </a>
                            </li>
                        }
                    </ul>
                }
            </div>

            <div class="flex items-center justify-between border-t border-(--color-border) bg-(--color-surface-subtle) px-4 py-2 text-xs">
                <a href="/documents" class="font-mono text-base-content/75 underline hover:decoration-dotted">
                    (t!(all_documents)) " →"
                </a>
                <span class="font-mono text-[11px] text-base-content/50">"Esc"</span>
            </div>
            }
        </div>
    })
}

#[shard]
async fn share_panel_shard(cx: &Cx, doc_id: String, open: bool) -> Result<impl View> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let rev = signal(cx, || 0usize);
    let invite_email = signal(cx, String::new);
    let invite_role = signal(cx, || "editor".to_string());
    let share_error = signal(cx, String::new);
    let _ = rev.get();

    let (members, inherited, public_url) = if !open {
        (Vec::new(), Vec::new(), None)
    } else {
        let Some(doc) = documents::get_document(db(cx), &user.id, &doc_id)? else {
            return Err(forbidden().into());
        };
        if !doc.role.can(Action::Share) {
            return Err(forbidden().into());
        }
        let members = sharing::list_members(db(cx), &user.id, &doc.id)?;
        let inherited = sharing::list_inherited_accesses(db(cx), &user.id, &doc)?;
        let origin = request_origin(cx);
        let public_url = doc
            .public_token
            .as_ref()
            .map(|tok| format!("{origin}/p/{tok}"));
        (members, inherited, public_url)
    };

    let doc_id_invite = doc_id.clone();
    let doc_id_enable = doc_id.clone();
    let doc_id_regen = doc_id.clone();
    let doc_id_disable = doc_id.clone();

    Ok(view! {
        <div class="mt-4 space-y-4">
            if open {
            // Invite form
            <div class="flex flex-wrap items-center gap-2">
                <input
                    type="email"
                    placeholder="address@example.com"
                    :value=$(invite_email.get())
                    @input=$(|e: Event| invite_email.set(e.target.value))
                    class="pad-input min-w-48 flex-1"
                >
                <select
                    :value=$(invite_role.get())
                    @change=$(|e: Event| invite_role.set(e.target.value))
                    class="pad-input w-28"
                >
                    <option value="editor">(t!(role_editor))</option>
                    <option value="viewer">(t!(role_viewer))</option>
                </select>
                <button
                    type="button"
                    @click=$(async |_e| {
                        let res = share_invite_proc(
                            doc_id_invite,
                            invite_email.get(),
                            invite_role.get(),
                        )
                        .await;
                        if res.is_empty() {
                            invite_email.set("".to_owned());
                            share_error.set("".to_owned());
                            rev.increment();
                        } else {
                            share_error.set(res);
                        }
                    })
                    class="pad-btn pad-btn-primary"
                >
                    (t!(invite))
                </button>
            </div>
            <p :hidden=$(share_error.get().is_empty()) class="text-xs text-error">
                $(share_error.get())
            </p>

            // Direct members
            if members.is_empty() {
                <p class="py-1 text-sm text-base-content/65">(t!(not_shared_yet))</p>
            } else {
                <ul class="divide-y divide-(--color-border)">
                    #[key(m.id.clone())]
                    for m in members {
                        let mid_role = m.id.clone();
                        let mid_rm = m.id.clone();
                        let is_editor = m.role == Role::Editor;
                        <li class="flex items-center justify-between gap-3 py-2 text-sm">
                            <span class="truncate">(m.email)</span>
                            <div class="flex shrink-0 items-center gap-1.5">
                                <select
                                    @change=$(async |e: Event| {
                                        let ok = change_member_role_proc(mid_role, e.target.value).await;
                                        if ok {
                                            rev.increment();
                                        }
                                    })
                                    class="pad-input pad-input-sm w-28"
                                >
                                    <option value="viewer" selected=(!is_editor)>(t!(role_viewer))</option>
                                    <option value="editor" selected=(is_editor)>(t!(role_editor))</option>
                                </select>
                                <button
                                    type="button"
                                    @click=$(async |_e| {
                                        let ok = remove_member_proc(mid_rm).await;
                                        if ok {
                                            rev.increment();
                                        }
                                    })
                                    class="pad-btn pad-btn-ghost pad-btn-sm"
                                >
                                    "×"
                                </button>
                            </div>
                        </li>
                    }
                </ul>
            }

            // Inherited accesses
            if !inherited.is_empty() {
                <div class="border-t border-(--color-border) pt-3">
                    <h3 class="font-mono text-xs font-medium uppercase tracking-wider">
                        (t!(inherited_accesses))
                    </h3>
                    <p class="mt-0.5 text-xs text-base-content/65">(t!(inherited_hint))</p>
                    <ul class="mt-1 divide-y divide-(--color-border)">
                        for acc in inherited {
                            <li class="flex items-center justify-between gap-3 py-1.5 text-xs">
                                <span class="truncate text-base-content/80">(acc.email)</span>
                                <span class="rounded-[2px] border border-(--color-border) bg-(--color-surface-subtle) px-2 py-0.5 font-mono">
                                    (acc.role.as_str())
                                </span>
                            </li>
                        }
                    </ul>
                </div>
            }

            // Public link
            <div class="border-t border-(--color-border) pt-4">
                <div class="flex flex-wrap items-start justify-between gap-3">
                    <div>
                        <h3 class="font-mono text-xs font-medium uppercase tracking-wider">(t!(public_link))</h3>
                        <p class="mt-0.5 text-xs text-base-content/65">
                            if public_url.is_some() {
                                (t!(public_link_on_hint))
                            } else {
                                (t!(public_link_off_hint))
                            }
                        </p>
                    </div>
                    if public_url.is_none() {
                        <button
                            type="button"
                            @click=$(async |_e| {
                                let ok = enable_public_link_proc(doc_id_enable).await;
                                if ok {
                                    rev.increment();
                                }
                            })
                            class="pad-btn pad-btn-sm"
                        >
                            (t!(create_link))
                        </button>
                    }
                </div>
                if let Some(url) = public_url {
                    <div class="mt-2.5 flex flex-wrap items-center gap-2">
                        <input
                            id="public-link-url"
                            type="text"
                            readonly=""
                            value=(url)
                            class="pad-input pad-input-sm min-w-48 flex-1 font-mono"
                        >
                        <button
                            type="button"
                            data-copy-target="#public-link-url"
                            class="pad-btn pad-btn-primary pad-btn-sm"
                        >
                            (t!(copy))
                        </button>
                        <button
                            type="button"
                            @click=$(async |_e| {
                                let ok = enable_public_link_proc(doc_id_regen).await;
                                if ok {
                                    rev.increment();
                                }
                            })
                            class="pad-btn pad-btn-ghost pad-btn-sm"
                        >
                            (t!(new_link))
                        </button>
                        <button
                            type="button"
                            @click=$(async |_e| {
                                let ok = disable_public_link_proc(doc_id_disable).await;
                                if ok {
                                    rev.increment();
                                }
                            })
                            class="pad-btn pad-btn-ghost pad-btn-sm text-error"
                        >
                            (t!(disable))
                        </button>
                    </div>
                }
            </div>
            }
        </div>
    })
}

#[procedure]
async fn share_invite_proc(cx: &Cx, doc_id: String, email: String, role: String) -> Result<String> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    match sharing::share_document(db(cx), &user.id, &doc_id, &email, &role) {
        Ok(_) => {
            hub(cx).reload_access(db(cx), &doc_id);
            Ok(String::new())
        }
        Err("no_such_user") => Ok("No account has this email address.".to_string()),
        Err("is_owner") => Ok("This is the document owner's address.".to_string()),
        Err("unconfirmed") => Ok("This account has not confirmed its email yet.".to_string()),
        Err(e) => Ok(format!("Could not share: {e}")),
    }
}

#[procedure]
async fn change_member_role_proc(cx: &Cx, membership_id: String, role: String) -> Result<bool> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    if let Ok(doc_id) = sharing::change_member_role(db(cx), &user.id, &membership_id, &role) {
        hub(cx).reload_access(db(cx), &doc_id);
        return Ok(true);
    }
    Ok(false)
}

#[procedure]
async fn remove_member_proc(cx: &Cx, membership_id: String) -> Result<bool> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    if let Ok(doc_id) = sharing::remove_member(db(cx), &user.id, &membership_id) {
        hub(cx).reload_access(db(cx), &doc_id);
        return Ok(true);
    }
    Ok(false)
}

#[procedure]
async fn enable_public_link_proc(cx: &Cx, doc_id: String) -> Result<bool> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    if sharing::enable_public_link(db(cx), &user.id, &doc_id).is_ok() {
        hub(cx).reload_access(db(cx), &doc_id);
        return Ok(true);
    }
    Ok(false)
}

#[procedure]
async fn disable_public_link_proc(cx: &Cx, doc_id: String) -> Result<bool> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    if sharing::disable_public_link(db(cx), &user.id, &doc_id).is_ok() {
        hub(cx).reload_access(db(cx), &doc_id);
        return Ok(true);
    }
    Ok(false)
}

#[shard]
async fn history_drawer_shard(
    cx: &Cx,
    doc_id: String,
    open: bool,
    preview_version_id: Signal<i64>,
    preview_version_at: Signal<String>,
) -> Result<impl View> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let points = if !open {
        Vec::new()
    } else {
        if documents::get_document(db(cx), &user.id, &doc_id)?.is_none() {
            return Err(forbidden().into());
        }
        history::versions(db(cx), &doc_id)?
    };

    Ok(view! {
        <ul class="flex-1 overflow-y-auto px-2 py-2">
            if open {
                if points.is_empty() {
                    <li class="px-2 py-4 text-sm text-base-content/65">(t!(no_history))</li>
                } else {
                    #[key(pt.id)]
                    for (idx, pt) in points.into_iter().enumerate() {
                        let vid = pt.id;
                        let label = format_utc_short(&pt.ended_at);
                        let label_clone = label.clone();
                        let url = format!("/documents/{}/version/{}", doc_id, vid);
                        <li>
                            <button
                                type="button"
                                @click=$(|_e| {
                                    preview_version_id.set(vid);
                                    preview_version_at.set(label_clone);
                                    raw!("fetch(${url}).then(r => r.json()).then(d => window.dispatchEvent(new CustomEvent('padocs:preview-version', { detail: d })))");
                                })
                                class="flex w-full cursor-pointer items-center justify-between gap-2 rounded-[3px] px-2.5 py-2 text-left font-mono text-xs hover:bg-base-200"
                            >
                                <span>(&label)</span>
                                if idx == 0 {
                                    <span class="text-[10.5px] text-base-content/60">(t!(the_latest))</span>
                                }
                            </button>
                        </li>
                    }
                }
            }
        </ul>
    })
}

// --- Document Sub-Routes (Rename, Sub-doc, Trash, Move, Files, Export, Version, Resolve Users) ---

#[derive(Deserialize)]
struct RenameBody {
    title: String,
}

#[route(POST "./rename")]
pub async fn rename(cx: &Cx, Json(body): Json<RenameBody>) -> Result<StatusCode> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    if body.title.chars().count() > 500 {
        return Ok(StatusCode::UNPROCESSABLE_ENTITY);
    }
    let doc_id = id(cx).to_string();
    let Some(updated) = documents::rename_document(db(cx), &user.id, &doc_id, &body.title)? else {
        return Err(forbidden().into());
    };
    hub(cx).notify_title_changed(&doc_id, updated.title, updated.updated_at);
    Ok(StatusCode::NO_CONTENT)
}

#[route(POST "./sub-document")]
pub async fn create_sub_doc(cx: &Cx) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let parent_id = id(cx);
    let Some(sub) = documents::create_sub_document(db(cx), &user.id, parent_id)? else {
        return Err(forbidden().into());
    };
    Ok(see_other(format!("/documents/{}", sub.id)))
}

#[route(POST "./trash")]
pub async fn trash_doc(cx: &Cx) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let doc_id = id(cx).to_string();
    let trashed_ids = trash::trash_document(db(cx), &user.id, &doc_id).map_err(|_| forbidden())?;
    for tid in trashed_ids {
        hub(cx).notify_revoked(&tid);
    }
    Ok(see_other("/documents?search=trash"))
}

#[derive(Deserialize)]
struct MoveForm {
    parent_id: String,
}

#[route(POST "./move")]
pub async fn move_doc(cx: &Cx, Form(form): Form<MoveForm>) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let doc_id = id(cx).to_string();
    let target = if form.parent_id.trim().is_empty() {
        None
    } else {
        Some(form.parent_id.trim())
    };
    tree::move_document(db(cx), &user.id, &doc_id, target)
        .map_err(|e| bad_request(e))?;
    hub(cx).reload_access(db(cx), &doc_id);
    Ok(see_other(format!("/documents/{doc_id}")))
}

#[derive(Serialize)]
struct FileUploadResponse {
    id: String,
    url: String,
}

#[route(POST "./files", with(BodyLimit::max(11 * 1024 * 1024)))]
pub async fn upload_doc_file(
    cx: &Cx,
    bytes: Bytes,
) -> Result<(StatusCode, Json<FileUploadResponse>)> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let doc_id = id(cx);
    let stored = files::upload_image(db(cx), &user.id, Some(doc_id), &bytes).map_err(
        |e| -> topcoat::Error {
            if e == "forbidden" {
                forbidden().into()
            } else {
                bad_request(e).into()
            }
        },
    )?;
    Ok((
        StatusCode::CREATED,
        Json(FileUploadResponse {
            url: format!("/files/{}", stored.id),
            id: stored.id,
        }),
    ))
}

path_param!(export_format);

#[route(GET "./export/{export_format}")]
pub async fn export_doc(cx: &Cx) -> Result<(StatusCode, HeaderMap, Vec<u8>)> {
    let user = require_user(cx).await?;
    let doc_id = id(cx);
    let fmt = export_format(cx);

    let Some(doc) = documents::get_document(db(cx), &user.id, doc_id)? else {
        return Err(not_found().into());
    };

    // Prefer live room blocks if active, else load from SQLite Yrs history
    let blocks = if let Some(room) = hub(cx).get_active(doc_id) {
        room.current_blocks()
    } else {
        history::load_blocks(db(cx), doc_id)?.unwrap_or_default()
    };

    let untitled = t!(untitled).resolve(cx);
    let base_name = export::export_filename(doc.title.as_deref(), &untitled);
    let lang = locale(cx).id().to_string();

    let (content_type, ext, bytes) = match fmt {
        "md" => (
            "text/markdown; charset=utf-8",
            "md",
            export::to_markdown(doc.title.as_deref(), &blocks).into_bytes(),
        ),
        "typ" => (
            "text/plain; charset=utf-8",
            "typ",
            export::to_typst(doc.title.as_deref(), &blocks, &lang).into_bytes(),
        ),
        "docx" => (
            "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
            "docx",
            export::to_docx(doc.title.as_deref(), &blocks),
        ),
        "pdf" => (
            "application/pdf",
            "pdf",
            export::to_pdf(doc.title.as_deref(), &blocks, &lang),
        ),
        _ => return Err(not_found().into()),
    };

    let mut hdrs = HeaderMap::new();
    hdrs.insert(http::header::CONTENT_TYPE, HeaderValue::from_static(content_type));
    hdrs.insert(
        http::header::CACHE_CONTROL,
        HeaderValue::from_static("private, no-store"),
    );
    if let Ok(cd) = HeaderValue::from_str(&format!(
        "attachment; filename=\"{base_name}.{ext}\""
    )) {
        hdrs.insert(http::header::CONTENT_DISPOSITION, cd);
    }
    Ok((StatusCode::OK, hdrs, bytes))
}

path_param!(version_id: i64 else bad_request);

#[derive(Serialize)]
struct VersionPreviewResponse {
    state_b64: String,
    ended_at: String,
}

#[route(GET "./version/{version_id}")]
pub async fn version_preview(cx: &Cx) -> Result<Json<VersionPreviewResponse>> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let doc_id = id(cx);
    let vid = *version_id(cx)?;
    if documents::get_document(db(cx), &user.id, doc_id)?.is_none() {
        return Err(forbidden().into());
    }
    let Some((state, ended_at)) = history::state_at_version(db(cx), doc_id, vid)? else {
        return Err(not_found().into());
    };
    Ok(Json(VersionPreviewResponse {
        state_b64: BASE64.encode(state),
        ended_at,
    }))
}

#[derive(Deserialize)]
struct ResolveUsersBody {
    ids: Vec<String>,
}

#[derive(Serialize)]
struct ResolvedUser {
    id: String,
    username: String,
    #[serde(rename = "avatarUrl")]
    avatar_url: String,
}

#[derive(Serialize)]
struct ResolveUsersResponse {
    users: Vec<ResolvedUser>,
}

#[route(POST "./resolve-users")]
pub async fn resolve_users(
    cx: &Cx,
    Json(body): Json<ResolveUsersBody>,
) -> Result<Json<ResolveUsersResponse>> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let doc_id = id(cx);
    if documents::get_document(db(cx), &user.id, doc_id)?.is_none() {
        return Err(forbidden().into());
    }
    let mut users = Vec::with_capacity(body.ids.len().min(50));
    for uid in body.ids.into_iter().take(50) {
        let has_access = documents::get_document_role(db(cx), &uid, doc_id)?.is_some();
        let username = if has_access {
            accounts::get_user_by_id(db(cx), &uid)?
                .map(|u| u.email)
                .unwrap_or_else(|| "Member".to_string())
        } else {
            "Member".to_string()
        };
        users.push(ResolvedUser {
            id: uid,
            username,
            avatar_url: String::new(),
        });
    }
    Ok(Json(ResolveUsersResponse { users }))
}

fn request_origin(cx: &Cx) -> String {
    let hdrs = headers(cx);
    let proto = hdrs
        .get("x-forwarded-proto")
        .and_then(|v| v.to_str().ok())
        .unwrap_or("http");
    let host = hdrs
        .get(http::header::HOST)
        .and_then(|v| v.to_str().ok())
        .unwrap_or("127.0.0.1:3000");
    format!("{proto}://{host}")
}
