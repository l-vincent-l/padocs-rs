use std::collections::HashMap;

use rusqlite::params;
use yrs::{
    Any, Doc, Transact, Xml, XmlElementPrelim, XmlFragment, XmlTextPrelim,
    types::Attrs,
    updates::encoder::Encode,
};

use crate::{
    db::{Db, now_iso},
    domain::{
        content::{
            Block, FRAGMENT_NAME, blocks_is_empty, blocks_to_excerpt, blocks_to_plain_text,
            read_blocks,
        },
        export, history,
    },
    tests::{confirmed_user, create_doc, yjs_state_with_paragraph},
};

fn doc_with_heading_levels(levels: &[Any]) -> Doc {
    let doc = Doc::new();
    let frag = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    let mut txn = doc.transact_mut();
    let group = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
    for (i, lvl) in levels.iter().enumerate() {
        let c = group.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let h = c.push_back(&mut txn, XmlElementPrelim::empty("heading"));
        h.insert_attribute(&mut txn, "level", lvl.clone());
        h.push_back(&mut txn, XmlTextPrelim::new(format!("H{i}")));
    }
    drop(txn);
    doc
}

// --- YexBlockNote.BlocksTest (5 tests) ---

#[test]
fn blocks_is_empty_for_empty_fragment() {
    let doc = Doc::new();
    assert!(blocks_is_empty(&read_blocks(&doc)));
}

#[test]
fn blocks_reads_props_inline_content_and_nested_blocks() {
    let doc = Doc::new();
    let frag = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = doc.transact_mut();
        let g = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));

        let c1 = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let h = c1.push_back(&mut txn, XmlElementPrelim::empty("heading"));
        h.insert_attribute(&mut txn, "level", Any::Number(2.0));
        let txt = h.push_back(&mut txn, XmlTextPrelim::new(""));
        let mut bold = Attrs::new();
        bold.insert("bold".into(), Any::Bool(true));
        yrs::Text::insert_with_attributes(&txt, &mut txn, 0, "Bold", bold);
        yrs::Text::insert_with_attributes(&txt, &mut txn, 4, " title", Attrs::new());

        let c2 = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let chk = c2.push_back(&mut txn, XmlElementPrelim::empty("checkListItem"));
        chk.insert_attribute(&mut txn, "checked", "true");
        chk.push_back(&mut txn, XmlTextPrelim::new("Done"));
        let ng = c2.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let nc = ng.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let np = nc.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        np.push_back(&mut txn, XmlTextPrelim::new("Nested"));
    }

    let blocks = read_blocks(&doc);
    assert_eq!(blocks.len(), 3);
    assert_eq!(blocks[0].kind, "h2");
    assert_eq!(blocks[0].html, "<strong>Bold</strong> title");
    assert_eq!(blocks[1].kind, "check");
    assert!(blocks[1].checked);
    assert_eq!(blocks[1].html, "Done");
    assert_eq!(blocks[2].kind, "paragraph");
    assert_eq!(blocks[2].html, "Nested");
}

#[test]
fn blocks_reads_heading_level_as_int_float_or_string() {
    let doc = doc_with_heading_levels(&[
        Any::BigInt(1),
        Any::Number(2.0),
        Any::String("3".into()),
    ]);
    let kinds: Vec<String> = read_blocks(&doc).into_iter().map(|b| b.kind).collect();
    assert_eq!(kinds, vec!["h1", "h2", "h3"]);
}

#[test]
fn blocks_reads_tables_as_rows_of_cells() {
    let doc = Doc::new();
    let frag = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = doc.transact_mut();
        let g = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let c = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let t = c.push_back(&mut txn, XmlElementPrelim::empty("table"));
        let r = t.push_back(&mut txn, XmlElementPrelim::empty("tableRow"));
        for val in ["A", "B"] {
            let cell = r.push_back(&mut txn, XmlElementPrelim::empty("tableCell"));
            let p = cell.push_back(&mut txn, XmlElementPrelim::empty("tableParagraph"));
            p.push_back(&mut txn, XmlTextPrelim::new(val));
        }
    }
    let blocks = read_blocks(&doc);
    assert_eq!(blocks[0].html, "A | B");
}

#[test]
fn blocks_clamps_heading_levels_and_ignores_stray_text_inside_tables() {
    let doc = doc_with_heading_levels(&[
        Any::BigInt(0),
        Any::BigInt(-3),
        Any::BigInt(99),
    ]);
    let kinds: Vec<String> = read_blocks(&doc).into_iter().map(|b| b.kind).collect();
    assert_eq!(kinds, vec!["h1", "h1", "h6"]);

    let tdoc = Doc::new();
    let frag = tdoc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = tdoc.transact_mut();
        let g = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let c = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let t = c.push_back(&mut txn, XmlElementPrelim::empty("table"));
        t.push_back(&mut txn, XmlTextPrelim::new("stray"));
        let r = t.push_back(&mut txn, XmlElementPrelim::empty("tableRow"));
        r.push_back(&mut txn, XmlTextPrelim::new("stray"));
        let cell = r.push_back(&mut txn, XmlElementPrelim::empty("tableCell"));
        let p = cell.push_back(&mut txn, XmlElementPrelim::empty("tableParagraph"));
        p.push_back(&mut txn, XmlTextPrelim::new("OK"));
    }
    let blocks = read_blocks(&tdoc);
    assert_eq!(blocks[0].html, "OK");
}

// --- YexBlockNote.MarkdownTest (9 tests) ---

#[test]
fn markdown_empty_for_empty_body() {
    assert_eq!(export::to_markdown(None, &[]), "");
    assert_eq!(export::to_markdown(None, &[Block::paragraph("")]), "");
}

#[test]
fn markdown_heading_levels_from_number_float_and_text() {
    let doc = doc_with_heading_levels(&[
        Any::BigInt(1),
        Any::Number(2.0),
        Any::String("3".into()),
    ]);
    let md = export::to_markdown(None, &read_blocks(&doc));
    assert_eq!(md.trim(), "# H0\n\n## H1\n\n### H2");
}

#[test]
fn markdown_separates_blocks_skips_empty_paragraphs_and_renders_code_language() {
    let mut code = Block::new("code", "x = 1");
    code.language = Some("elixir".to_string());
    let md = export::to_markdown(
        None,
        &[
            Block::new("h2", "Title"),
            Block::paragraph("First"),
            Block::paragraph(""),
            Block::new("quote", "Quoted"),
            code,
        ],
    );
    assert_eq!(
        md.trim(),
        "## Title\n\nFirst\n\n> Quoted\n\n```elixir\nx = 1\n```"
    );
}

#[test]
fn markdown_keeps_list_items_and_checklists_and_resets_numbering() {
    let mut done = Block::new("check", "Done");
    done.checked = true;
    let todo = Block::new("check", "Todo");
    let md = export::to_markdown(
        None,
        &[
            Block::new("numbered", "One"),
            Block::new("numbered", "Two"),
            done,
            todo,
            Block::paragraph("After"),
            Block::new("numbered", "Again"),
        ],
    );
    assert!(md.contains("1. One\n2. Two\n- [x] Done\n- [ ] Todo\n"));
    assert!(md.contains("After\n\n1. Again"));
}

#[test]
fn markdown_writes_inline_formatting_and_links() {
    let doc = Doc::new();
    let frag = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = doc.transact_mut();
        let g = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let c = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let p = c.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));
        let txt = p.push_back(&mut txn, XmlTextPrelim::new(""));
        let mut bold = Attrs::new();
        bold.insert("bold".into(), Any::Bool(true));
        let mut both = Attrs::new();
        both.insert("bold".into(), Any::Bool(true));
        both.insert("italic".into(), Any::Bool(true));
        let mut link = Attrs::new();
        let mut lm = HashMap::new();
        lm.insert("href".to_string(), Any::String("https://example.com".into()));
        link.insert("link".into(), Any::Map(std::sync::Arc::new(lm)));

        let mut pos = 0u32;
        for (s, a) in [
            ("Plain ", Attrs::new()),
            ("bold", bold),
            (" ", Attrs::new()),
            ("both", both),
            (" and ", Attrs::new()),
            ("a link", link),
        ] {
            yrs::Text::insert_with_attributes(&txt, &mut txn, pos, s, a);
            pos += s.len() as u32;
        }
    }
    let md = export::to_markdown(None, &read_blocks(&doc));
    assert_eq!(
        md.trim(),
        "Plain **bold** **_both_** and [a link](https://example.com)"
    );
}

#[test]
fn markdown_writes_images_with_caption() {
    let mut img = Block::new("image", "");
    img.url = Some("https://example.com/a.png".to_string());
    img.caption = Some("A cat".to_string());
    assert_eq!(
        export::to_markdown(None, &[img]).trim(),
        "![A cat](https://example.com/a.png)"
    );
}

#[test]
fn markdown_formats_long_whitespace_runs_in_linear_time() {
    let spaces = " ".repeat(20_000);
    let b = Block::paragraph(format!("<strong>a{spaces}b</strong>"));
    let md = export::to_markdown(None, &[b]);
    assert_eq!(md.trim(), format!("**a{spaces}b**"));
}

#[test]
fn markdown_escapes_code_fences_inline_backticks_urls_and_labels() {
    let mut code = Block::new("code", "before\n```\nafter");
    code.language = Some("elixir\n`evil".to_string());
    let mut img = Block::new("image", "");
    img.url = Some("https://example.com/a (1).png".to_string());
    img.caption = Some("Cat [1]".to_string());

    let md = export::to_markdown(None, &[code, img]);
    assert_eq!(
        md.trim(),
        "````elixirevil\nbefore\n```\nafter\n````\n\n![Cat \\[1\\]](https://example.com/a%20%281%29.png)"
    );

    let p = Block::paragraph(
        "<code>`code`</code> <a href=\"https://example.com/Elixir_(lang)\">Wiki [en]</a> <a href=\"https://example.com/code\"><code>a[b]</code></a> <a href=\"https://example.com/plain\">`a[b]`</a>",
    );
    let md2 = export::to_markdown(None, &[Block::new("h6", "Deep"), p]);
    assert_eq!(
        md2.trim(),
        "###### Deep\n\n`` `code` `` [Wiki \\[en\\]](https://example.com/Elixir_%28lang%29) [`a[b]`](https://example.com/code) [\\`a\\[b\\]\\`](https://example.com/plain)"
    );
}

#[test]
fn markdown_normalizes_line_breaks_inside_inline_code() {
    let md = export::to_markdown(
        None,
        &[
            Block::paragraph("<code>a\n``b</code>"),
            Block::paragraph("after"),
        ],
    );
    assert_eq!(md.trim(), "```a ``b```\n\nafter");
}

// --- YexBlockNote.TextTest (4 tests) ---

#[test]
fn text_one_line_per_non_empty_block_including_nested() {
    let doc = Doc::new();
    let frag = doc.get_or_insert_xml_fragment(FRAGMENT_NAME);
    {
        let mut txn = doc.transact_mut();
        let g = frag.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let c1 = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let h = c1.push_back(&mut txn, XmlElementPrelim::empty("heading"));
        h.insert_attribute(&mut txn, "level", "1");
        h.push_back(&mut txn, XmlTextPrelim::new("Title"));

        let c2 = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        c2.push_back(&mut txn, XmlElementPrelim::empty("paragraph"));

        let c3 = g.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let li = c3.push_back(&mut txn, XmlElementPrelim::empty("bulletListItem"));
        li.push_back(&mut txn, XmlTextPrelim::new("Item"));
        let ng = c3.push_back(&mut txn, XmlElementPrelim::empty("blockGroup"));
        let nc = ng.push_back(&mut txn, XmlElementPrelim::empty("blockContainer"));
        let sli = nc.push_back(&mut txn, XmlElementPrelim::empty("bulletListItem"));
        sli.push_back(&mut txn, XmlTextPrelim::new("Sub item"));
    }
    assert_eq!(blocks_to_plain_text(&read_blocks(&doc)), "Title\nItem\nSub item");
}

#[test]
fn empty_is_true_for_empty_and_whitespace_paragraphs() {
    assert!(blocks_is_empty(&[]));
    assert!(blocks_is_empty(&[Block::paragraph(""), Block::paragraph("   ")]));
}

#[test]
fn empty_is_false_for_text_image_divider_or_nested_text() {
    assert!(!blocks_is_empty(&[Block::paragraph("hello")]));
    let mut img = Block::new("image", "");
    img.url = Some("/files/1".to_string());
    assert!(!blocks_is_empty(&[img]));
    assert!(!blocks_is_empty(&[Block::new("hr", "")]));
}

// --- YexBlockNote.TypstTest (6 tests) ---

#[test]
fn typst_string_escapes_quotes_and_backslashes() {
    assert_eq!(export::typst_string(r#"a "b" \ c"#), r#""a \"b\" \\ c""#);
}

#[test]
fn typst_body_text_is_never_markup_or_code() {
    let hostile = r#"= #import "x": * _a_ *b* $x$ // c /* d @e <f> [g] ~ - + 1. \ `h`"#;
    let state = yjs_state_with_paragraph(hostile);
    let doc = crate::domain::content::decode_doc_from_updates(Some(&state), &[]);
    let out = export::to_typst(None, &read_blocks(&doc), "fr");
    assert!(out.contains(&format!("#{}", export::typst_string(hostile))));
}

#[test]
fn typst_settings_and_title_when_given_or_none() {
    let with_title = export::to_typst(Some("Le \"titre\" #1"), &[Block::paragraph("Text")], "fr");
    assert!(with_title.contains(r#"#set document(title: "Le \"titre\" #1")"#));
    assert!(with_title.contains(r#"#set text(lang: "fr", size: 11pt)"#));
    assert!(with_title.contains(r#"#text(size: 1.8em, weight: "bold", "Le \"titre\" #1")"#));

    let without_title = export::to_typst(None, &[], "en");
    assert!(without_title.contains("#set document(title: none)"));
    assert!(without_title.contains(r#"#set text(lang: "en", size: 11pt)"#));
}

#[test]
fn typst_headings_lists_quotes_code_divider_and_images() {
    let mut done = Block::new("check", "Done");
    done.checked = true;
    let mut code = Block::new("code", r##"IO.puts("#hi")"##);
    code.language = Some("elixir".to_string());
    let mut img = Block::new("image", "");
    img.url = Some("https://e.x/a.png".to_string());
    img.caption = Some("A cat".to_string());

    let out = export::to_typst(
        None,
        &[
            Block::new("h2", "Title"),
            Block::new("bullet", "Item"),
            Block::new("numbered", "Sub"),
            done,
            Block::new("check", "Todo"),
            Block::new("quote", "Wise words"),
            code,
            Block::new("hr", ""),
            img,
        ],
        "fr",
    );

    assert!(out.contains(r##"#heading(level: 2)[#"Title"]"##));
    assert!(out.contains(r##"- #"Item""##));
    assert!(out.contains(r##"+ #"Sub""##));
    assert!(out.contains(r##"- #"☑ "#"Done""##));
    assert!(out.contains(r##"- #"☐ "#"Todo""##));
    assert!(out.contains(r##"#quote(block: true)[#"Wise words"]"##));
    assert!(out.contains(r##"#raw(block: true, lang: "elixir", "IO.puts(\"#hi\")")"##));
    assert!(out.contains("#line(length: 100%, stroke: 0.5pt + gray)"));
    assert!(out.contains(r##"#link("https://e.x/a.png")[#"Image : A cat"]"##));
}

#[test]
fn typst_image_label_respects_document_language() {
    let mut img = Block::new("image", "");
    img.url = Some("https://e.x/a.png".to_string());
    img.caption = Some("Cat".to_string());

    let en = export::to_typst(None, std::slice::from_ref(&img), "en");
    let fr = export::to_typst(None, std::slice::from_ref(&img), "fr");
    assert!(en.contains(r##"#"Image: Cat""##));
    assert!(fr.contains(r##"#"Image : Cat""##));
}

// --- Padocs.Document.BodyTest (4 tests) ---

#[test]
fn excerpt_is_none_for_empty_body() {
    assert_eq!(blocks_to_excerpt(&read_blocks(&Doc::new())), None);
    assert_eq!(blocks_to_excerpt(&[Block::paragraph("")]), None);
}

#[test]
fn excerpt_has_first_three_non_blank_blocks_including_nested() {
    let blocks = vec![
        Block::new("h1", "Title"),
        Block::paragraph("   "),
        Block::new("bullet", "Item"),
        Block::new("bullet", "Sub item"),
        Block::paragraph("Not shown"),
    ];
    assert_eq!(
        blocks_to_excerpt(&blocks).as_deref(),
        Some("Title\nItem\nSub item")
    );
}

#[test]
fn excerpt_keeps_text_of_formatted_parts() {
    let b = Block::paragraph("Hello <strong>world</strong>");
    assert_eq!(blocks_to_excerpt(&[b]).as_deref(), Some("Hello world"));
}

#[test]
fn excerpt_is_cut_to_280_characters() {
    let long = "a".repeat(400);
    let ex = blocks_to_excerpt(&[Block::paragraph(long)]).unwrap();
    assert_eq!(ex.chars().count(), 280);
}

// --- Padocs.Document.MarkdownTest (2 tests) & SnapshotTest (1 test) ---

#[test]
fn document_markdown_from_saved_snapshot_and_empty_without_snapshot() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let doc = create_doc(&db, &user, Some("Notes"));

    // Empty without snapshot
    let ydoc0 = history::load_doc(&db, &doc.id).unwrap().unwrap();
    assert_eq!(export::to_markdown(None, &read_blocks(&ydoc0)), "");

    // Body of saved snapshot
    let now = now_iso();
    history::append_update(&db, &doc.id, &yjs_state_with_paragraph("Hello"), &now, &now).unwrap();
    let ydoc1 = history::load_doc(&db, &doc.id).unwrap().unwrap();
    assert_eq!(export::to_markdown(None, &read_blocks(&ydoc1)).trim(), "Hello");
}

#[test]
fn snapshots_keep_utf8_binaries_containing_nul_bytes_intact() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let doc = create_doc(&db, &user, Some("Binary"));
    let utf8_with_nul: &[u8] = b"abc\0def";

    {
        let conn = db.lock();
        conn.execute(
            "UPDATE documents SET snapshot = ?1 WHERE id = ?2",
            params![utf8_with_nul, &doc.id],
        )
        .unwrap();
    }

    let snap: Option<Vec<u8>> = db
        .lock()
        .query_row(
            "SELECT snapshot FROM documents WHERE id = ?1",
            params![&doc.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(snap.as_deref(), Some(utf8_with_nul));

    // Also verify Yjs encode_v1 containing NUL bytes roundtrips intact through document_updates
    let payload = yrs::sync::Message::Sync(yrs::sync::SyncMessage::Update(utf8_with_nul.to_vec())).encode_v1();
    let now = now_iso();
    history::append_update(&db, &doc.id, &payload, &now, &now).unwrap();
    let stored: Vec<u8> = db
        .lock()
        .query_row(
            "SELECT data FROM document_updates WHERE document_id = ?1 LIMIT 1",
            params![&doc.id],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(stored, payload);
}
