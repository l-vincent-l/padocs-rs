use std::collections::{HashMap, HashSet};

use crate::{
    db::Db,
    domain::{
        content::read_blocks,
        documents, export, history,
        import::{
            ArchivePlan, SkipReason, SkippedEntry, import_yjs_document, parse_frontmatter_meta,
            plan_archive,
        },
        policy::Role,
        sharing, tags, tree,
    },
    tests::{confirmed_user, create_doc, yjs_state_with_paragraph},
};

fn plan_tree(plan: &ArchivePlan) -> Vec<(String, Option<String>, Option<String>)> {
    let titles: HashMap<&str, &str> = plan
        .documents
        .iter()
        .map(|d| (d.key.as_str(), d.title.as_str()))
        .collect();
    plan.documents
        .iter()
        .map(|d| {
            (
                d.title.clone(),
                d.parent.as_deref().and_then(|p| titles.get(p).map(|s| (*s).to_string())),
                d.path.clone(),
            )
        })
        .collect()
}

// --- Padocs.Document.ArchiveTest (16 tests) ---

#[test]
fn archive_folder_becomes_parent_and_files_under_archive_root() {
    let plan = plan_archive(
        &[
            "Notes.md",
            "Projets/Budget.md",
            "Projets/Planning.html",
            "Lettre.docx",
            "lisez.txt",
        ],
        "Export.zip",
        1000,
    );

    assert_eq!(
        plan_tree(&plan),
        vec![
            ("Export".into(), None, None),
            ("Lettre".into(), Some("Export".into()), Some("Lettre.docx".into())),
            ("lisez".into(), Some("Export".into()), Some("lisez.txt".into())),
            ("Notes".into(), Some("Export".into()), Some("Notes.md".into())),
            ("Projets".into(), Some("Export".into()), None),
            ("Budget".into(), Some("Projets".into()), Some("Projets/Budget.md".into())),
            ("Planning".into(), Some("Projets".into()), Some("Projets/Planning.html".into())),
        ]
    );
    let formats: HashMap<Option<&str>, Option<&str>> = plan
        .documents
        .iter()
        .map(|d| (d.path.as_deref(), d.format.as_deref()))
        .collect();
    assert_eq!(formats[&Some("Notes.md")], Some("markdown"));
    assert_eq!(formats[&Some("lisez.txt")], Some("markdown"));
    assert_eq!(formats[&Some("Projets/Planning.html")], Some("html"));
    assert_eq!(formats[&Some("Lettre.docx")], Some("docx"));
    assert_eq!(formats[&None], None);
    assert!(plan.skipped.is_empty());
}

#[test]
fn archive_single_top_folder_becomes_root() {
    let plan = plan_archive(
        &["Coffre/", "Coffre/A.md", "Coffre/Sous/B.md"],
        "coffre-2026.zip",
        1000,
    );
    assert_eq!(
        plan_tree(&plan),
        vec![
            ("Coffre".into(), None, None),
            ("A".into(), Some("Coffre".into()), Some("Coffre/A.md".into())),
            ("Sous".into(), Some("Coffre".into()), None),
            ("B".into(), Some("Sous".into()), Some("Coffre/Sous/B.md".into())),
        ]
    );
}

#[test]
fn archive_notion_file_and_folder_same_name_merge_into_one_document() {
    let plan = plan_archive(
        &[
            "Wiki/Accueil 0123456789abcdef0123456789abcdef.md",
            "Wiki/Accueil 0123456789abcdef0123456789abcdef/Équipe 89abcdef0123456789abcdef01234567.md",
        ],
        "notion.zip",
        1000,
    );
    assert_eq!(
        plan_tree(&plan),
        vec![
            ("Wiki".into(), None, None),
            (
                "Accueil".into(),
                Some("Wiki".into()),
                Some("Wiki/Accueil 0123456789abcdef0123456789abcdef.md".into()),
            ),
            (
                "Équipe".into(),
                Some("Accueil".into()),
                Some("Wiki/Accueil 0123456789abcdef0123456789abcdef/Équipe 89abcdef0123456789abcdef01234567.md".into()),
            ),
        ]
    );
}

#[test]
fn archive_siblings_sorted_case_insensitively() {
    let plan = plan_archive(&["b.md", "A.md", "c/x.md"], "z.zip", 1000);
    let titles: Vec<&str> = plan.documents.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, vec!["z", "A", "b", "c", "x"]);
}

#[test]
fn archive_images_are_attachments_not_documents() {
    let plan = plan_archive(
        &["Notes.md", "img/Photo.PNG", "img/b.jpeg", "c.gif", "d.webp"],
        "a.zip",
        1000,
    );
    let titles: Vec<&str> = plan.documents.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, vec!["a", "Notes"]);
    let mut att = plan.attachments;
    att.sort();
    assert_eq!(att, vec!["c.gif", "d.webp", "img/Photo.PNG", "img/b.jpeg"]);
    assert!(plan.skipped.is_empty());
}

#[test]
fn archive_hidden_and_system_files_ignored_silently() {
    let plan = plan_archive(
        &[
            "Notes.md",
            ".obsidian/app.json",
            ".obsidian/notes.md",
            "Sous/.DS_Store",
            "__MACOSX/._Notes.md",
            "Thumbs.db",
            "desktop.ini",
        ],
        "a.zip",
        1000,
    );
    let titles: Vec<&str> = plan.documents.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, vec!["a", "Notes"]);
    assert!(plan.skipped.is_empty());
    assert!(plan.attachments.is_empty());
}

#[test]
fn archive_unsupported_files_and_unsafe_paths_reported() {
    let mut plan = plan_archive(
        &[
            "Notes.md",
            "budget.xlsx",
            "../evil.md",
            "/etc/passwd.md",
            "a/../../b.md",
            r"x\..\y.md",
        ],
        "a.zip",
        1000,
    );
    let titles: Vec<&str> = plan.documents.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, vec!["a", "Notes"]);
    plan.skipped.sort_by(|a, b| a.path.cmp(&b.path));
    assert_eq!(
        plan.skipped,
        vec![
            SkippedEntry { path: "../evil.md".into(), reason: SkipReason::Unsafe },
            SkippedEntry { path: "/etc/passwd.md".into(), reason: SkipReason::Unsafe },
            SkippedEntry { path: "a/../../b.md".into(), reason: SkipReason::Unsafe },
            SkippedEntry { path: "budget.xlsx".into(), reason: SkipReason::Unsupported },
            SkippedEntry { path: r"x\..\y.md".into(), reason: SkipReason::Unsafe },
        ]
    );
}

#[test]
fn archive_empty_folders_create_no_documents() {
    let plan = plan_archive(
        &["Notes.md", "vide/", "images/a.png", "autres/budget.xlsx"],
        "a.zip",
        1000,
    );
    let titles: Vec<&str> = plan.documents.iter().map(|d| d.title.as_str()).collect();
    assert_eq!(titles, vec!["a", "Notes"]);
    assert_eq!(
        plan.skipped,
        vec![SkippedEntry {
            path: "autres/budget.xlsx".into(),
            reason: SkipReason::Unsupported,
        }]
    );
}

#[test]
fn archive_windows_separators_read_as_folders() {
    let plan = plan_archive(&[r"Dossier\Notes.md", r"Dossier\Sous\A.md"], "a.zip", 1000);
    assert_eq!(
        plan_tree(&plan),
        vec![
            ("Dossier".into(), None, None),
            ("Notes".into(), Some("Dossier".into()), Some(r"Dossier\Notes.md".into())),
            ("Sous".into(), Some("Dossier".into()), None),
            ("A".into(), Some("Sous".into()), Some(r"Dossier\Sous\A.md".into())),
        ]
    );
}

#[test]
fn archive_respects_max_documents_and_reports_too_many() {
    let plan = plan_archive(&["f1.md", "f2.md", "f3.md", "f4.md", "f5.md"], "a.zip", 3);
    assert_eq!(plan.documents.len(), 3);
    let reasons: Vec<SkipReason> = plan.skipped.into_iter().map(|s| s.reason).collect();
    assert_eq!(reasons, vec![SkipReason::TooMany; 3]);
}

#[test]
fn archive_parents_come_before_children_and_keys_are_unique() {
    let plan = plan_archive(&["a/b/c/d.md", "a/e.md", "f.md"], "x.zip", 1000);
    let mut seen = HashSet::new();
    for doc in &plan.documents {
        assert!(doc.parent.as_deref().is_none_or(|p| seen.contains(p)));
        assert!(seen.insert(doc.key.as_str()));
    }
}

#[test]
fn archive_without_documents_has_no_root() {
    let plan = plan_archive(&["a.png", "b.xlsx"], "x.zip", 1000);
    assert!(plan.documents.is_empty());
}

#[test]
fn frontmatter_inline_list_title_and_tags() {
    let (title, tags) = parse_frontmatter_meta(Some(
        "title: \"Ma note\"\ntags: [recette, \"dessert du soir\", '#sucré']\ndate: 2024-01-02\n",
    ));
    assert_eq!(title.as_deref(), Some("Ma note"));
    assert_eq!(tags, vec!["recette", "dessert du soir", "sucré"]);
}

#[test]
fn frontmatter_dashed_list_commas_and_singular_tag() {
    assert_eq!(
        parse_frontmatter_meta(Some("tags:\n  - un\n  - \"deux mots\"\nother: x\n")),
        (None, vec!["un".into(), "deux mots".into()])
    );
    assert_eq!(
        parse_frontmatter_meta(Some("tags: un, #deux\ntitle: Titre")),
        (Some("Titre".into()), vec!["un".into(), "deux".into()])
    );
    assert_eq!(
        parse_frontmatter_meta(Some("tag: seul")),
        (None, vec!["seul".into()])
    );
}

#[test]
fn frontmatter_logseq_properties_and_first_block() {
    assert_eq!(
        parse_frontmatter_meta(Some(
            "title:: Ma page\ntags:: [[deux mots]], recette, #[[sucré]]"
        )),
        (
            Some("Ma page".into()),
            vec!["deux mots".into(), "recette".into(), "sucré".into()]
        )
    );
    assert_eq!(
        parse_frontmatter_meta(Some("tags:: [[un]] [[deux]]")),
        (None, vec!["un".into(), "deux".into()])
    );
    assert_eq!(
        parse_frontmatter_meta(Some("- title:: Bloc\n  tags:: a, b")),
        (Some("Bloc".into()), vec!["a".into(), "b".into()])
    );
}

#[test]
fn frontmatter_nothing_usable() {
    assert_eq!(parse_frontmatter_meta(Some("")), (None, vec![]));
    assert_eq!(parse_frontmatter_meta(Some("title:\ntags: []")), (None, vec![]));
    assert_eq!(parse_frontmatter_meta(None), (None, vec![]));
}

// --- Padocs.Document.ImportTest (7 tests) ---

#[test]
fn import_creates_document_with_content_and_excerpt() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let doc = import_yjs_document(
        &db,
        &user.id,
        "Recette",
        &yjs_state_with_paragraph("Des crêpes"),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(doc.title.as_deref(), Some("Recette"));
    assert_eq!(doc.owner_id, user.id);
    assert_eq!(doc.excerpt.as_deref(), Some("Des crêpes"));
    let ydoc = history::load_doc(&db, &doc.id).unwrap().unwrap();
    assert_eq!(export::to_markdown(None, &read_blocks(&ydoc)).trim(), "Des crêpes");
}

#[test]
fn import_under_writable_parent_orders_after_siblings() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let parent = import_yjs_document(&db, &user.id, "Dossier", &yjs_state_with_paragraph(""), None, &[]).unwrap();
    let first = import_yjs_document(
        &db,
        &user.id,
        "Un",
        &yjs_state_with_paragraph("1"),
        Some(&parent.id),
        &[],
    )
    .unwrap();
    let second = import_yjs_document(
        &db,
        &user.id,
        "Deux",
        &yjs_state_with_paragraph("2"),
        Some(&parent.id),
        &[],
    )
    .unwrap();
    assert_eq!(first.parent_id.as_deref(), Some(parent.id.as_str()));
    assert!(second.position.unwrap() > first.position.unwrap());
    let children: Vec<String> = tree::list_children(&db, &user.id, &parent.id, Role::Owner)
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(children, vec![first.id, second.id]);
}

#[test]
fn import_checks_parent_write_permissions() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let other = confirmed_user(&db);
    let theirs = create_doc(&db, &other, Some("Le leur"));
    assert_eq!(
        import_yjs_document(&db, &user.id, "Intrus", &yjs_state_with_paragraph("x"), Some(&theirs.id), &[])
            .unwrap_err(),
        "forbidden"
    );

    let viewer_of = create_doc(&db, &other, Some("Lu"));
    sharing::share_document(&db, &other.id, &viewer_of.id, &user.email, "viewer").unwrap();
    assert_eq!(
        import_yjs_document(&db, &user.id, "Intrus", &yjs_state_with_paragraph("x"), Some(&viewer_of.id), &[])
            .unwrap_err(),
        "forbidden"
    );

    let editor_of = create_doc(&db, &other, Some("Écrit"));
    sharing::share_document(&db, &other.id, &editor_of.id, &user.email, "editor").unwrap();
    let invited = import_yjs_document(
        &db,
        &user.id,
        "Invité",
        &yjs_state_with_paragraph("x"),
        Some(&editor_of.id),
        &[],
    )
    .unwrap();
    assert_eq!(invited.owner_id, user.id);
    assert!(documents::get_document(&db, &other.id, &invited.id).unwrap().is_some());
}

#[test]
fn import_attaches_valid_tags_and_skips_invalid() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let doc = import_yjs_document(
        &db,
        &user.id,
        "Recette",
        &yjs_state_with_paragraph("x"),
        None,
        &["Dessert", "   ", "Rapide"],
    )
    .unwrap();
    let mut labels: Vec<String> = tags::list_document_tags(&db, &doc.id)
        .unwrap()
        .into_iter()
        .map(|t| t.label)
        .collect();
    labels.sort();
    assert_eq!(labels, vec!["Dessert", "Rapide"]);
}

#[test]
fn import_refuses_non_yjs_binary_state() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    assert_eq!(
        import_yjs_document(&db, &user.id, "Bad", &[1, 2, 3], None, &[]).unwrap_err(),
        "unreadable content"
    );
}

#[test]
fn import_refuses_oversized_state() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let big = vec![b'x'; 5_000_001];
    assert_eq!(
        import_yjs_document(&db, &user.id, "Big", &big, None, &[]).unwrap_err(),
        "content too large"
    );
}

#[test]
fn import_truncates_title_longer_than_maximum_length() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let long_title = "a".repeat(600);
    let doc = import_yjs_document(
        &db,
        &user.id,
        &long_title,
        &yjs_state_with_paragraph("x"),
        None,
        &[],
    )
    .unwrap();
    assert_eq!(doc.title.unwrap().chars().count(), 500);
}
