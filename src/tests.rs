use std::io::{Cursor, Write};
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{
    db::{Db, now_iso},
    domain::{
        accounts,
        content::{Block, apply_blocks_to_doc, blocks_is_empty, blocks_to_excerpt, blocks_to_plain_text, read_blocks},
        documents, export, history, import,
        policy::{Action, Role},
        search::{self, SnippetSegment},
        sharing, tags, trash, tree,
    },
};

#[test]
fn auth_register_authenticate_and_tokens() {
    let db = Db::open_in_memory().unwrap();
    let (user, confirm_token) =
        accounts::register_user(&db, "Alice@Example.com", "secretpass123", "secretpass123", Some("fr"))
            .unwrap();
    assert_eq!(user.email, "alice@example.com");
    assert!(accounts::authenticate(&db, "ALICE@example.com", "secretpass123").is_ok());
    assert!(accounts::authenticate(&db, "alice@example.com", "wrong").is_err());

    // Duplicate email rejected
    assert!(accounts::register_user(&db, "alice@example.com", "secretpass123", "secretpass123", None).is_err());

    // Consume confirmation token
    let confirmed = accounts::consume_email_token(&db, &confirm_token, "confirm").unwrap();
    assert_eq!(confirmed.id, user.id);

    // Password reset token
    let reset_tok = accounts::create_email_token(&db, &user.id, "reset", &user.email, 3600).unwrap();
    accounts::reset_password_with_token(&db, &reset_tok, "newpassword99", "newpassword99").unwrap();
    assert!(accounts::authenticate(&db, "alice@example.com", "newpassword99").is_ok());
    assert!(accounts::authenticate(&db, "alice@example.com", "secretpass123").is_err());
}

#[test]
fn tree_inheritance_sharing_and_reordering() {
    let db = Db::open_in_memory().unwrap();
    let (alice, _) = accounts::register_user(&db, "alice@test.fr", "password123", "password123", None).unwrap();
    let (bob, _) = accounts::register_user(&db, "bob@test.fr", "password123", "password123", None).unwrap();

    let root = documents::create_document(&db, &alice.id, Some("Root"), None).unwrap();
    let child1 = documents::create_sub_document(&db, &alice.id, &root.id).unwrap().unwrap();
    let child2 = documents::create_sub_document(&db, &alice.id, &root.id).unwrap().unwrap();

    // Bob cannot see root or children initially
    assert!(documents::get_document(&db, &bob.id, &root.id).unwrap().is_none());
    assert!(documents::get_document(&db, &bob.id, &child1.id).unwrap().is_none());

    // Share root with Bob as editor -> Bob inherits editor on children
    sharing::share_document(&db, &alice.id, &root.id, &bob.email, "editor").unwrap();
    let bob_child = documents::get_document(&db, &bob.id, &child1.id).unwrap().unwrap();
    assert_eq!(bob_child.role, Role::Editor);
    assert!(bob_child.role.can(Action::Write));
    assert!(!bob_child.role.can(Action::Share));

    // Bob creates a grandchild -> Bob owns it, Alice inherits Owner!
    let grandchild = documents::create_sub_document(&db, &bob.id, &child1.id).unwrap().unwrap();
    let alice_gc = documents::get_document(&db, &alice.id, &grandchild.id).unwrap().unwrap();
    assert_eq!(alice_gc.role, Role::Owner);

    // Cycle check: cannot move root under its own child
    assert_eq!(
        tree::move_document(&db, &alice.id, &root.id, Some(&child1.id)),
        Err("cycle")
    );

    // Reorder child2 before child1
    tree::place_document(&db, &alice.id, &child2.id, &child1.id, "before").unwrap();
    let ordered = tree::list_children(&db, &alice.id, &root.id, Role::Owner).unwrap();
    assert_eq!(ordered[0].id, child2.id);
    assert_eq!(ordered[1].id, child1.id);

    // Public link works, then stops after disabling
    let pub_tok = sharing::enable_public_link(&db, &alice.id, &root.id).unwrap();
    assert!(sharing::get_public_document(&db, &pub_tok).unwrap().is_some());
    sharing::disable_public_link(&db, &alice.id, &root.id).unwrap();
    assert!(sharing::get_public_document(&db, &pub_tok).unwrap().is_none());
}

#[test]
fn french_fts5_search_and_tags() {
    let db = Db::open_in_memory().unwrap();
    let (alice, _) = accounts::register_user(&db, "alice@test.fr", "password123", "password123", None).unwrap();

    let doc = documents::create_document(&db, &alice.id, Some("Projet Écoles"), None).unwrap();
    let now = now_iso();
    search::index_document(
        &db,
        &doc.id,
        "Projet Écoles",
        "Les associations financent les écoles rurales en France.",
        &now,
    )
    .unwrap();

    // Accent-insensitive + French stemming + prefix search
    let hits = search::search_documents(&db, &alice.id, "ecole associ", None, None, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert_eq!(hits[0].document.id, doc.id);
    assert!(hits[0].snippet.iter().any(|s| matches!(s, SnippetSegment::Mark(_))));

    // Negation excludes matching document
    let excluded = search::search_documents(&db, &alice.id, "ecole -france", None, None, None).unwrap();
    assert!(excluded.is_empty());

    // Tags: case-insensitive, deterministic color, auto-deleted when unused
    let t1 = tags::add_tag(&db, &alice.id, &doc.id, "  Urgent  ").unwrap().unwrap();
    let t2 = tags::add_tag(&db, &alice.id, &doc.id, "urgent").unwrap().unwrap();
    assert_eq!(t1.id, t2.id);
    assert_eq!(tags::visible_tags(&db, &alice.id).unwrap().len(), 1);

    tags::remove_tag(&db, &alice.id, &doc.id, &t1.id).unwrap();
    assert!(tags::visible_tags(&db, &alice.id).unwrap().is_empty());
}

#[test]
fn yrs_history_compaction_trash_exports_and_zip_import() {
    let db = Db::open_in_memory().unwrap();
    let (alice, _) = accounts::register_user(&db, "alice@test.fr", "password123", "password123", None).unwrap();
    let doc = documents::create_document(&db, &alice.id, Some("Spec"), None).unwrap();

    // Apply two revisions via Yrs CRDT in distinct history buckets
    let ydoc = yrs::Doc::new();
    let b1 = vec![Block::new("h1", "Intro"), Block::paragraph("First version")];
    let u1 = apply_blocks_to_doc(&ydoc, &b1).unwrap();
    let id1 = history::append_update(&db, &doc.id, &u1, "2026-01-01T10:00:00Z", "2026-01-01T10:00:00Z").unwrap();

    let b2 = vec![Block::new("h1", "Intro"), Block::paragraph("Second version with <strong>bold</strong>")];
    let u2 = apply_blocks_to_doc(&ydoc, &b2).unwrap();
    let id2 = history::append_update(&db, &doc.id, &u2, "2026-02-01T10:00:00Z", "2026-02-01T10:00:00Z").unwrap();

    history::compact(&db, &doc.id).unwrap();
    let loaded = read_blocks(&history::load_doc(&db, &doc.id).unwrap().unwrap());
    assert_eq!(loaded.len(), 2);
    assert!(!blocks_is_empty(&loaded));
    assert!(blocks_to_excerpt(&loaded).unwrap().contains("Intro"));
    assert!(blocks_to_plain_text(&loaded).contains("Second version"));

    let (v1, _) = history::blocks_at_version(&db, &doc.id, id1).unwrap().unwrap();
    assert_eq!(v1[1].html, "First version");
    let (v2, _) = history::blocks_at_version(&db, &doc.id, id2).unwrap().unwrap();
    assert!(v2[1].html.contains("<strong>bold</strong>"));

    // Exports
    let md = export::to_markdown(Some("Spec"), &loaded);
    assert!(md.contains("# Spec"));
    assert!(md.contains("**bold**"));

    let typ = export::to_typst(Some("Spec"), &loaded, "fr");
    assert!(typ.contains("= Spec"));

    let docx = export::to_docx(Some("Spec"), &loaded);
    assert_eq!(&docx[0..2], b"PK");

    let pdf = export::to_pdf(Some("Spec"), &loaded, "fr");
    assert!(pdf.starts_with(b"%PDF"));

    // Trash & restore
    trash::trash_document(&db, &alice.id, &doc.id).unwrap();
    assert!(documents::get_document(&db, &alice.id, &doc.id).unwrap().is_none());
    assert_eq!(trash::list_trash(&db, &alice.id).unwrap().len(), 1);
    assert!(trash::restore_document(&db, &alice.id, &doc.id).unwrap());
    assert!(documents::get_document(&db, &alice.id, &doc.id).unwrap().is_some());

    // Zip archive import with frontmatter tags & wiki-links
    let mut zip_buf = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut zip_buf);
        let opts = SimpleFileOptions::default();
        zw.start_file("notes/Index.md", opts).unwrap();
        zw.write_all(b"---\ntitle: Home\ntags: [work, urgent]\n---\nSee [[Second Note]]!").unwrap();
        zw.start_file("notes/Second Note.md", opts).unwrap();
        zw.write_all(b"# Hello\nContent here.").unwrap();
        zw.finish().unwrap();
    }
    let res = import::import_zip_archive(&db, &alice.id, "vault.zip", zip_buf.get_ref()).unwrap();
    assert_eq!(res.imported_count, 2);
    assert!(res.root_document_id.is_some());
}
