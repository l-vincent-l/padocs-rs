use std::io::{Cursor, Write};

use yrs::{Any, Doc, Transact, Xml, XmlElementPrelim, XmlFragment, XmlTextPrelim};
use zip::{ZipWriter, write::SimpleFileOptions};

use crate::{
    db::Db,
    domain::{
        content::{
            Block, FRAGMENT_NAME, apply_blocks_to_doc, blocks_is_empty, blocks_to_plain_text,
            read_blocks,
        },
        documents, export, files, import, sharing, trash,
    },
    tests::{confirmed_user, create_doc, fixture_image},
};

#[test]
fn files_upload_validation_exif_stripping_permissions_and_purge() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc = create_doc(&db, &owner, Some("Notes"));
    let png = fixture_image("plain.png");

    // Owner and editor can upload
    let editor = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &doc.id, &editor.email, "editor").unwrap();
    for u in [&owner, &editor] {
        let f = files::upload_image(&db, &u.id, Some(&doc.id), &png).unwrap();
        assert_eq!(f.content_type, "image/png");
        let (_, stored) = files::get_readable_file(&db, Some(&u.id), &f.id).unwrap().unwrap();
        assert!(!stored.is_empty());
    }

    // Viewer & stranger refused
    let viewer = confirmed_user(&db);
    let stranger = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &doc.id, &viewer.email, "viewer").unwrap();
    for u in [&viewer, &stranger] {
        assert_eq!(files::upload_image(&db, &u.id, Some(&doc.id), &png).unwrap_err(), "forbidden");
    }
    assert_eq!(files::upload_image(&db, &owner.id, Some("not-an-id"), &png).unwrap_err(), "forbidden");

    // Rejects non-images and corrupted image headers
    for bad in [
        b"<svg xmlns='http://www.w3.org/2000/svg'><script>alert(1)</script></svg>".as_slice(),
        b"just text".as_slice(),
        b"".as_slice(),
        b"\xFF\xD8\xFF\xE0jpeg".as_slice(),
        b"\x89PNG\r\n\x1A\nrest".as_slice(),
    ] {
        assert_eq!(
            files::upload_image(&db, &owner.id, Some(&doc.id), bad).unwrap_err(),
            "unsupported_type"
        );
    }

    // Accepts JPEG, GIF, WebP
    for (name, mime) in [
        ("photo.jpg", "image/jpeg"),
        ("plain.gif", "image/gif"),
        ("photo.webp", "image/webp"),
    ] {
        let f = files::upload_image(&db, &owner.id, Some(&doc.id), &fixture_image(name)).unwrap();
        assert_eq!(f.content_type, mime);
    }

    // Strips EXIF / camera metadata ("SecretCam") from photo.png
    let photo = fixture_image("photo.png");
    assert!(photo.windows(9).any(|w| w == b"SecretCam"));
    let stripped = files::upload_image(&db, &owner.id, Some(&doc.id), &photo).unwrap();
    let (_, stored) = files::get_readable_file(&db, Some(&owner.id), &stripped.id)
        .unwrap()
        .unwrap();
    assert!(!stored.windows(9).any(|w| w == b"SecretCam"));

    // Rejects oversized files (> 10 MB)
    let mut big = png.clone();
    big.resize(files::MAX_FILE_BYTES + 1, 0u8);
    assert_eq!(files::upload_image(&db, &owner.id, Some(&doc.id), &big).unwrap_err(), "too_large");

    // Access control: viewer reads, stranger/anonymous refused unless public link active
    let f = files::upload_image(&db, &owner.id, Some(&doc.id), &png).unwrap();
    assert!(files::get_readable_file(&db, Some(&viewer.id), &f.id).unwrap().is_some());
    assert!(files::get_readable_file(&db, Some(&stranger.id), &f.id).unwrap().is_none());
    assert!(files::get_readable_file(&db, None, &f.id).unwrap().is_none());

    sharing::enable_public_link(&db, &owner.id, &doc.id).unwrap();
    assert!(files::get_readable_file(&db, None, &f.id).unwrap().is_some());
    sharing::disable_public_link(&db, &owner.id, &doc.id).unwrap();
    assert!(files::get_readable_file(&db, None, &f.id).unwrap().is_none());

    // Purging parent deletes files on disk for parent + child
    let child = documents::create_sub_document(&db, &owner.id, &doc.id).unwrap().unwrap();
    let cf = files::upload_image(&db, &owner.id, Some(&child.id), &png).unwrap();
    trash::trash_document(&db, &owner.id, &doc.id).unwrap();
    assert!(files::get_readable_file(&db, Some(&viewer.id), &f.id).unwrap().is_none());
    trash::purge_document(&db, &owner.id, &doc.id).unwrap();
    assert!(files::list_ids(&db, &[&doc.id, &child.id]).unwrap().is_empty());
    assert!(!db.files_dir().join(&f.id).exists());
    assert!(!db.files_dir().join(&cf.id).exists());
}

#[test]
fn blocknote_xml_fragment_parsing_tables_headings_and_exports() {
    // Build a raw BlockNote XmlFragment as BlockNote/y-prosemirror writes it
    let doc = Doc::new();
    let frag = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = doc.transact_mut();
        let group = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));

        // Heading with float level 2.0 (as JS writes)
        let c1 = group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let h = c1.push_back(&mut txn, XmlElementPrelim::empty("heading"));
        h.insert_attribute(&mut txn, "level", Any::Number(2.0));
        h.push_back(&mut txn, XmlTextPrelim::new("Section"));

        // CheckListItem checked="true" with nested child blockGroup
        let c2 = group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let chk = c2.push_back(&mut txn, XmlElementPrelim::empty("checkListItem"));
        chk.insert_attribute(&mut txn, "checked", Any::String("true".into()));
        chk.push_back(&mut txn, XmlTextPrelim::new("Done task"));
        let nested_group = c2.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let nc = nested_group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let np = nc.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        np.push_back(&mut txn, XmlTextPrelim::new("Nested note"));

        // Table
        let c3 = group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let tbl = c3.push_back(&mut txn, XmlElementPrelim::empty("table"));
        let row = tbl.push_back(&mut txn, XmlElementPrelim::empty("tableRow"));
        for val in ["CellA", "CellB"] {
            let cell = row.push_back(&mut txn, XmlElementPrelim::empty("tableCell"));
            let tp = cell.push_back(&mut txn, XmlElementPrelim::empty("tableParagraph"));
            tp.push_back(&mut txn, XmlTextPrelim::new(val));
        }

        // Divider + image
        let c4 = group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        c4.push_back(&mut txn, XmlElementPrelim::empty("divider"));
        let c5 = group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let img = c5.push_back(&mut txn, XmlElementPrelim::empty("image"));
        img.insert_attribute(&mut txn, "url", "https://example.com/a.png");
        img.insert_attribute(&mut txn, "caption", "A cat");
    }

    let blocks = read_blocks(&doc);
    assert!(!blocks_is_empty(&blocks));
    assert_eq!(blocks[0].kind, "h2");
    assert_eq!(blocks[0].html, "Section");
    assert_eq!(blocks[1].kind, "check");
    assert!(blocks[1].checked);
    assert_eq!(blocks[2].html, "Nested note");
    assert!(blocks_to_plain_text(&blocks).contains("CellA | CellB"));

    let md = export::to_markdown(Some("Titre"), &blocks);
    assert!(md.contains("## Section"));
    assert!(md.contains("- [x] Done task"));
    assert!(md.contains("![A cat](https://example.com/a.png)"));

    let typ = export::to_typst(Some("Titre"), &blocks, "fr");
    assert!(typ.contains("#set text(lang: \"fr\""));
    assert!(typ.contains("#heading(level: 2)[#\"Section\"]"));

    let pdf = export::to_pdf(Some("Titre"), &blocks, "fr");
    assert!(pdf.starts_with(b"%PDF"));
    let docx = export::to_docx(Some("Titre"), &blocks);
    assert_eq!(&docx[0..2], b"PK");

    // Empty doc detection
    let empty_doc = Doc::new();
    assert!(blocks_is_empty(&read_blocks(&empty_doc)));

    // Roundtrip write & read via apply_blocks_to_doc
    let round = Doc::new();
    apply_blocks_to_doc(
        &round,
        &[
            Block::new("h1", "Hello"),
            Block::paragraph("Text with <strong>bold</strong> and <code>code</code>"),
        ],
    );
    let back = read_blocks(&round);
    assert_eq!(back.len(), 2);
    assert_eq!(back[0].kind, "h1");
    assert!(back[1].html.contains("<strong>bold</strong>"));
    assert!(back[1].html.contains("<code>code</code>"));
}

#[test]
fn zip_archive_import_frontmatter_logseq_notion_and_wikilinks() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let png = fixture_image("plain.png");

    let mut buf = Cursor::new(Vec::new());
    {
        let mut zw = ZipWriter::new(&mut buf);
        let opts = SimpleFileOptions::default();
        zw.start_file(".obsidian/workspace.json", opts).unwrap();
        zw.write_all(b"{}").unwrap();
        zw.start_file("notes/Home 0123456789abcdef0123456789abcdef.md", opts).unwrap();
        zw.write_all(b"---\ntitle: Home\ntags: [work, urgent]\n---\nSee [[Guide]]!\n![pic](img.png)").unwrap();
        zw.start_file("notes/Guide.md", opts).unwrap();
        zw.write_all(b"title:: Guide\ntags:: [[docs]]\nHello from Logseq.").unwrap();
        zw.start_file("notes/img.png", opts).unwrap();
        zw.write_all(&png).unwrap();
        zw.finish().unwrap();
    }

    let res = import::import_zip_archive(&db, &owner.id, "export.zip", buf.get_ref()).unwrap();
    assert_eq!(res.imported_count, 2);
    let root_id = res.root_document_id.unwrap();
    let (all, _) = documents::list_documents(&db, &owner.id, "own", None, 50).unwrap();
    assert!(all.iter().any(|d| d.id == root_id));
    assert!(all.iter().any(|d| d.title.as_deref() == Some("Home")));
    assert!(all.iter().any(|d| d.title.as_deref() == Some("Guide")));
}
