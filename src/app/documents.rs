pub mod id;

use serde::{Deserialize, Serialize};
use topcoat::{
    Result,
    context::Cx,
    router::{
        BodyLimit, StatusCode,
        content::{Json, multipart::Multipart},
        error::{SeeOther, bad_request, forbidden, see_other, unauthorized},
        page, query_params, route,
    },
    runtime::{Event, procedure, shard, signal},
    view::{View, view},
};

use crate::{
    auth::{current_user, db, hub, require_user},
    domain::{
        documents, import,
        search::{self, SnippetSegment},
        tags, trash, tree,
    },
    t,
    ui::{app_header, format_utc_short, tag_chip},
};

#[query_params]
struct DocsQuery {
    scope: Option<String>,
    tag: Option<String>,
    search: Option<String>,
}

#[page]
pub async fn page(cx: &Cx) -> Result<impl View> {
    let user = require_user(cx).await?;
    let q = query_params::<DocsQuery>(cx).ok();
    let initial_scope = match q {
        Some(ref x) if x.search.as_deref() == Some("trash") => "trash".to_string(),
        Some(ref x) => x
            .scope
            .as_deref()
            .filter(|s| matches!(*s, "recent" | "own" | "shared" | "trash"))
            .unwrap_or("recent")
            .to_string(),
        None => "recent".to_string(),
    };
    let initial_tag = q
        .and_then(|x| x.tag.clone())
        .unwrap_or_default();

    let query_sig = signal(cx, String::new);
    let scope_sig = signal(cx, move || initial_scope);
    let tag_sig = signal(cx, move || initial_tag);
    let import_open = signal(cx, || false);

    let search_ph = t!(search_placeholder).resolve(cx).into_owned();

    Ok(view! {
        app_header(user: Some(user.clone()), documents_page: true, return_to: Some("/documents".to_string()))
        <main class="px-4 py-8 sm:px-6 sm:py-10 lg:px-8">
            <div class="mx-auto max-w-3xl space-y-5">
                <div class="flex flex-wrap items-end justify-between gap-3">
                    <h1 id="documents-title" class="text-2xl font-semibold tracking-tight">
                        (t!(documents))
                    </h1>

                    <div id="new-document-group" class="relative flex items-center">
                        <form method="post" action="/documents/new">
                            <button
                                id="documents-new"
                                type="submit"
                                class="pad-btn pad-btn-primary pad-btn-sm rounded-r-none"
                            >
                                "+ " (t!(new_document))
                            </button>
                        </form>
                        <button
                            id="import-menu-button"
                            type="button"
                            @click=$(|_e| import_open.toggle())
                            aria-label=(t!(import_label))
                            class="pad-btn pad-btn-primary pad-btn-sm rounded-l-none border-l border-l-white/25 px-2"
                        >
                            "▾"
                        </button>
                        <div
                            :hidden=$(!import_open.get())
                            class="absolute top-[calc(100%+6px)] right-0 z-50 w-64 rounded-[4px] border border-(--color-border-strong) bg-base-100 p-1 shadow-pop"
                        >
                            <label class="flex cursor-pointer flex-col rounded-[3px] px-2.5 py-2 text-[13px] hover:bg-base-200">
                                <span>(t!(import_files))</span>
                                <span class="font-mono text-[10.5px] text-base-content/65">(t!(import_files_hint))</span>
                                <input
                                    type="file"
                                    multiple=""
                                    accept=".md,.markdown,.txt,.html,.htm,.zip"
                                    data-padocs-import=""
                                    class="sr-only"
                                >
                            </label>
                            <label class="flex cursor-pointer flex-col rounded-[3px] px-2.5 py-2 text-[13px] hover:bg-base-200">
                                <span>(t!(import_folder))</span>
                                <span class="font-mono text-[10.5px] text-base-content/65">(t!(import_folder_hint))</span>
                                <input
                                    type="file"
                                    webkitdirectory=""
                                    data-padocs-import=""
                                    class="sr-only"
                                >
                            </label>
                        </div>
                    </div>
                </div>

                <section class="overflow-hidden rounded-[4px] border border-(--color-border-strong) bg-base-100 shadow-sheet">
                    // Search bar
                    <div class="flex items-center gap-2 border-b border-(--color-border) px-3.5 py-3 sm:px-4">
                        <span class="font-mono text-sm text-base-content/55" aria-hidden="true">"⌕"</span>
                        <input
                            id="documents-search-input"
                            type="search"
                            placeholder=(search_ph)
                            autocomplete="off"
                            :value=$(query_sig.get())
                            @input=$(|e: Event| query_sig.set(e.target.value))
                            class="min-w-28 grow bg-transparent text-[14.5px] outline-none placeholder:text-base-content/55"
                        >
                    </div>

                    // Scope tabs
                    <div class="flex flex-wrap items-center justify-between gap-2 border-b border-(--color-border) bg-(--color-surface-subtle) px-3.5 py-2 sm:px-4">
                        <div class="flex flex-wrap items-center gap-1.5 font-mono text-xs">
                            <button
                                type="button"
                                @click=$(|_e| {
                                    scope_sig.set("recent".to_owned());
                                    tag_sig.set("".to_owned());
                                })
                                :class=$(if scope_sig.get() == "recent" {
                                    "cursor-pointer rounded-[3px] border border-primary bg-accent px-2 py-1 font-medium text-base-content"
                                } else {
                                    "cursor-pointer rounded-[3px] border border-transparent px-2 py-1 text-base-content/70 hover:bg-base-200"
                                })
                            >
                                (t!(scope_recent))
                            </button>
                            <button
                                type="button"
                                @click=$(|_e| scope_sig.set("own".to_owned()))
                                :class=$(if scope_sig.get() == "own" {
                                    "cursor-pointer rounded-[3px] border border-primary bg-accent px-2 py-1 font-medium text-base-content"
                                } else {
                                    "cursor-pointer rounded-[3px] border border-transparent px-2 py-1 text-base-content/70 hover:bg-base-200"
                                })
                            >
                                (t!(scope_own))
                            </button>
                            <button
                                type="button"
                                @click=$(|_e| scope_sig.set("shared".to_owned()))
                                :class=$(if scope_sig.get() == "shared" {
                                    "cursor-pointer rounded-[3px] border border-primary bg-accent px-2 py-1 font-medium text-base-content"
                                } else {
                                    "cursor-pointer rounded-[3px] border border-transparent px-2 py-1 text-base-content/70 hover:bg-base-200"
                                })
                            >
                                (t!(scope_shared))
                            </button>
                            <button
                                type="button"
                                @click=$(|_e| {
                                    scope_sig.set("trash".to_owned());
                                    tag_sig.set("".to_owned());
                                })
                                :class=$(if scope_sig.get() == "trash" {
                                    "cursor-pointer rounded-[3px] border border-primary bg-accent px-2 py-1 font-medium text-base-content"
                                } else {
                                    "cursor-pointer rounded-[3px] border border-transparent px-2 py-1 text-base-content/70 hover:bg-base-200"
                                })
                            >
                                (t!(scope_trash))
                            </button>
                        </div>
                    </div>

                    // Reactive server-rendered results shard!
                    documents_list_shard(
                        query: $(query_sig.get()),
                        scope: $(scope_sig.get()),
                        tag_id: $(tag_sig.get()),
                        tag_sig: tag_sig,
                    )
                </section>
            </div>
        </main>
    })
}

#[shard]
async fn documents_list_shard(
    cx: &Cx,
    query: String,
    scope: String,
    tag_id: String,
    tag_sig: topcoat::runtime::Signal<String>,
) -> Result<impl View> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let limit_sig = signal(cx, || 50usize);
    let refresh_sig = signal(cx, || 0usize);
    let limit = limit_sig.get().clamp(10, 500);
    let _rev = refresh_sig.get();

    let active_tag_opt = if tag_id.is_empty() {
        None
    } else {
        tags::get_tag_by_id(db(cx), &tag_id)?
    };
    let top_tags = tags::top_tags(db(cx), &user.id, 12)?;
    let untitled = t!(untitled).resolve(cx).into_owned();
    let is_trash = scope == "trash";
    let trashed = if is_trash {
        trash::list_trash(db(cx), &user.id)?
    } else {
        Vec::new()
    };

    let trimmed = query.trim();
    let is_search = !is_trash && !trimmed.is_empty();

    let (hits, docs, has_more) = if is_trash {
        (Vec::new(), Vec::new(), false)
    } else if is_search {
        let h = search::search_documents(
            db(cx),
            &user.id,
            trimmed,
            active_tag_opt.as_ref().map(|t| t.id.as_str()),
            None,
            Some(scope.as_str()),
        )?;
        (h, Vec::new(), false)
    } else {
        let (d, more) = documents::list_documents(
            db(cx),
            &user.id,
            &scope,
            active_tag_opt.as_ref().map(|t| t.id.as_str()),
            limit,
        )?;
        (Vec::new(), d, more)
    };

    Ok(view! {
        <div>
            if is_trash {
                if !trashed.is_empty() {
                    <div class="flex justify-end border-b border-(--color-border) bg-(--color-surface-subtle) px-4 py-2">
                        <button
                            type="button"
                            @click=$(async |_e| {
                                let n = empty_trash_proc().await;
                                if n >= 0 {
                                    refresh_sig.increment();
                                }
                            })
                            class="pad-btn pad-btn-sm pad-btn-error"
                        >
                            (t!(empty_trash))
                        </button>
                    </div>
                }
                if trashed.is_empty() {
                    <p class="px-4 py-8 text-center text-sm text-base-content/65">(t!(no_trash))</p>
                } else {
                    <ul class="divide-y divide-(--color-border)">
                        #[key(doc.id.clone())]
                        for doc in trashed {
                            let doc_id_restore = doc.id.clone();
                            let doc_id_purge = doc.id.clone();
                            <li class="flex flex-wrap items-center justify-between gap-3 px-4 py-3 text-sm">
                                <div class="min-w-0 flex-1">
                                    <p class="truncate font-medium">(doc.title.as_deref().unwrap_or(&untitled))</p>
                                    if let Some(ref ex) = doc.excerpt {
                                        <p class="mt-0.5 truncate text-xs text-base-content/65">(ex)</p>
                                    }
                                </div>
                                <div class="flex items-center gap-2">
                                    <button
                                        type="button"
                                        @click=$(async |_e| {
                                            let ok = restore_doc_proc(doc_id_restore).await;
                                            if ok {
                                                refresh_sig.increment();
                                            }
                                        })
                                        class="pad-btn pad-btn-sm"
                                    >
                                        (t!(restore))
                                    </button>
                                    <button
                                        type="button"
                                        @click=$(async |_e| {
                                            let ok = purge_doc_proc(doc_id_purge).await;
                                            if ok {
                                                refresh_sig.increment();
                                            }
                                        })
                                        class="pad-btn pad-btn-sm pad-btn-error"
                                    >
                                        (t!(delete_forever))
                                    </button>
                                </div>
                            </li>
                        }
                    </ul>
                }
            } else {
                // Tags bar
                if !top_tags.is_empty() || active_tag_opt.is_some() {
                    <div class="flex flex-wrap items-center gap-1.5 border-b border-(--color-border) bg-(--color-surface-subtle) px-3.5 py-2 sm:px-4">
                        <span class="font-mono text-[10.5px] uppercase tracking-wider text-base-content/60">
                            (t!(tags_label))
                        </span>
                        if let Some(ref atag) = active_tag_opt {
                            tag_chip(
                                tag: atag.clone(),
                                <button
                                    type="button"
                                    @click=$(|_e| tag_sig.set("".to_owned()))
                                    class="ml-0.5 cursor-pointer font-bold opacity-70 hover:opacity-100"
                                >
                                    "×"
                                </button>
                            )
                        } else {
                            #[key(tg.id.clone())]
                            for tg in top_tags {
                                let tid_proc = tg.id.clone();
                                let tid_set = tg.id.clone();
                                <button
                                    type="button"
                                    @click=$(async |_e| {
                                        let ok = record_tag_click_proc(tid_proc).await;
                                        if ok {
                                            tag_sig.set(tid_set);
                                        }
                                    })
                                    class="cursor-pointer"
                                >
                                    tag_chip(tag: tg)
                                </button>
                            }
                        }
                    </div>
                }

                if is_search {
                    if hits.is_empty() {
                        <p class="px-4 py-8 text-center text-sm text-base-content/65">(t!(no_results))</p>
                    } else {
                        <ul class="divide-y divide-(--color-border)">
                            for hit in hits {
                                let href_str = format!("/documents/{}", hit.document.id);
                                <li>
                                    <a href=(href_str) class="block px-4 py-3 no-underline transition-colors hover:bg-(--color-surface-subtle)">
                                        <div class="flex items-center justify-between gap-2">
                                            <span class="truncate text-sm font-medium text-base-content">
                                                (hit.document.title.as_deref().unwrap_or(&untitled))
                                            </span>
                                            <span class="shrink-0 font-mono text-[11px] text-base-content/55">
                                                (format_utc_short(&hit.document.updated_at))
                                            </span>
                                        </div>
                                        if !hit.snippet.is_empty() {
                                            <p class="mt-1 line-clamp-2 text-xs text-base-content/75">
                                                for seg in hit.snippet {
                                                    match seg {
                                                        SnippetSegment::Plain(s) => { <span>(s)</span> }
                                                        SnippetSegment::Mark(m) => { <mark class="search-mark">(m)</mark> }
                                                    }
                                                }
                                            </p>
                                        }
                                        if !hit.document.tags.is_empty() {
                                            <div class="mt-1.5 flex flex-wrap gap-1">
                                                for tg in hit.document.tags {
                                                    tag_chip(tag: tg)
                                                }
                                            </div>
                                        }
                                    </a>
                                </li>
                            }
                        </ul>
                    }
                } else if docs.is_empty() {
                    <p class="px-4 py-8 text-center text-sm text-base-content/65">(t!(no_results))</p>
                } else {
                    <ul class="divide-y divide-(--color-border)">
                        for doc in docs {
                            let href_str = format!("/documents/{}", doc.id);
                            <li>
                                <a href=(href_str) class="block px-4 py-3 no-underline transition-colors hover:bg-(--color-surface-subtle)">
                                    <div class="flex items-center justify-between gap-2">
                                        <span class="truncate text-sm font-medium text-base-content">
                                            (doc.title.as_deref().unwrap_or(&untitled))
                                        </span>
                                        <span class="shrink-0 font-mono text-[11px] text-base-content/55">
                                            (format_utc_short(&doc.updated_at))
                                        </span>
                                    </div>
                                    if let Some(ref ex) = doc.excerpt {
                                        <p class="mt-0.5 line-clamp-2 text-xs text-base-content/65">(ex)</p>
                                    }
                                    if !doc.tags.is_empty() {
                                        <div class="mt-1.5 flex flex-wrap gap-1">
                                            for tg in doc.tags {
                                                tag_chip(tag: tg)
                                            }
                                        </div>
                                    }
                                </a>
                            </li>
                        }
                    </ul>
                    if has_more {
                        <div class="border-t border-(--color-border) p-3 text-center">
                            <button
                                type="button"
                                @click=$(|_e| limit_sig.set(limit_sig.get() + 50))
                                class="pad-btn pad-btn-sm"
                            >
                                (t!(show_more))
                            </button>
                        </div>
                    }
                }
            }
        </div>
    })
}

#[procedure]
async fn record_tag_click_proc(cx: &Cx, tag_id: String) -> Result<bool> {
    if let Some(user) = current_user(cx).await? {
        let _ = tags::record_tag_search(db(cx), &user.id, &tag_id);
        return Ok(true);
    }
    Ok(false)
}

#[procedure]
async fn restore_doc_proc(cx: &Cx, doc_id: String) -> Result<bool> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let ok = trash::restore_document(db(cx), &user.id, &doc_id)?;
    if ok {
        hub(cx).reload_access(db(cx), &doc_id);
    }
    Ok(ok)
}

#[procedure]
async fn purge_doc_proc(cx: &Cx, doc_id: String) -> Result<bool> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    Ok(trash::purge_document(db(cx), &user.id, &doc_id)?)
}

#[procedure]
async fn empty_trash_proc(cx: &Cx) -> Result<usize> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    Ok(trash::empty_trash(db(cx), &user.id)?)
}

#[route(POST "./new")]
pub async fn create_new(cx: &Cx) -> Result<SeeOther> {
    let user = require_user(cx).await?;
    let doc = documents::create_document(db(cx), &user.id, None, None)?;
    Ok(see_other(format!("/documents/{}", doc.id)))
}

#[derive(Deserialize)]
struct TreeMoveBody {
    action: String,
    id: String,
    parent_id: Option<String>,
    sibling_id: Option<String>,
    place: Option<String>,
}

#[route(POST "./tree-move")]
pub async fn tree_move(cx: &Cx, Json(body): Json<TreeMoveBody>) -> Result<StatusCode> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let res = match body.action.as_str() {
        "move" => tree::move_document(db(cx), &user.id, &body.id, body.parent_id.as_deref()),
        "place" => tree::place_document(
            db(cx),
            &user.id,
            &body.id,
            body.sibling_id.as_deref().unwrap_or(""),
            body.place.as_deref().unwrap_or("after"),
        ),
        _ => return Err(bad_request("invalid action").into()),
    };
    match res {
        Ok(()) => {
            hub(cx).reload_access(db(cx), &body.id);
            Ok(StatusCode::NO_CONTENT)
        }
        Err("forbidden") => Err(forbidden().into()),
        Err(e) => Err(bad_request(e).into()),
    }
}

#[derive(Serialize)]
struct ImportResponse {
    redirect: Option<String>,
    imported: usize,
}

#[route(POST "./import", with(BodyLimit::max(200 * 1024 * 1024)))]
pub async fn import_files(
    cx: &Cx,
    mut multipart: Multipart,
) -> Result<(StatusCode, Json<ImportResponse>)> {
    let Some(user) = current_user(cx).await? else {
        return Err(unauthorized().into());
    };
    let mut first_id: Option<String> = None;
    let mut imported = 0usize;

    while let Some(field) = multipart.next_field().await? {
        let filename = field
            .file_name()
            .map(str::to_owned)
            .unwrap_or_else(|| "import.md".to_string());
        let data = field.bytes().await?;
        if let Ok(Some(doc)) = import::import_single_file(db(cx), &user.id, &filename, &data, None)
        {
            if first_id.is_none() {
                first_id = Some(doc.id);
            }
            imported += 1;
        }
    }

    Ok((
        StatusCode::OK,
        Json(ImportResponse {
            redirect: first_id.map(|id| format!("/documents/{id}")),
            imported,
        }),
    ))
}
