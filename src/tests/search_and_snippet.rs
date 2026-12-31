use crate::{
    db::{Db, now_iso},
    domain::{
        documents,
        search::{self, SnippetSegment},
        sharing, tags, trash,
    },
    tests::{confirmed_user, create_doc},
};

fn search_ids(db: &Db, user_id: &str, q: &str, tag_id: Option<&str>) -> Vec<String> {
    search::search_documents(db, user_id, q, tag_id, None, None)
        .unwrap()
        .into_iter()
        .map(|h| h.document.id)
        .collect()
}

#[test]
fn search_stemming_accents_apostrophes_prefix_quotes_negation_and_tags() {
    let db = Db::open_in_memory().unwrap();
    let user = confirmed_user(&db);
    let doc = create_doc(&db, &user, Some("Recette de la tarte"));
    let statuts = create_doc(&db, &user, Some("Les statuts de l'association"));
    let ecole = create_doc(&db, &user, Some("Rentrée à l'École"));
    let pommes = create_doc(&db, &user, Some("La tarte aux pommes"));

    assert_eq!(search_ids(&db, &user.id, "tarte", None).len(), 2);
    assert!(search_ids(&db, &user.id, "gâteau", None).is_empty());

    // French stemming & accent folding
    assert_eq!(search_ids(&db, &user.id, "statut", None), vec![statuts.id.clone()]);
    assert_eq!(search_ids(&db, &user.id, "ecoles", None), vec![ecole.id.clone()]);

    // Apostrophe as word separator & last-word prefix matching (>= 2 chars)
    {
        let db2 = Db::open_in_memory().unwrap();
        let u2 = confirmed_user(&db2);
        let assoc = create_doc(&db2, &u2, Some("Les statuts de l'association"));
        assert_eq!(search_ids(&db2, &u2.id, "l'association", None), vec![assoc.id.clone()]);
        assert_eq!(search_ids(&db2, &u2.id, "associa", None), vec![assoc.id.clone()]);
        assert_eq!(search_ids(&db2, &u2.id, "l'Associ", None), vec![assoc.id.clone()]);
        // Only the last word gets prefix matching
        assert!(search_ids(&db2, &u2.id, "assoc tartelette", None).is_empty());
        assert!(search_ids(&db2, &u2.id, "z", None).is_empty());
    }

    // Empty / punctuation-only queries return empty without crashing
    assert!(search_ids(&db, &user.id, "   ", None).is_empty());
    assert!(search_ids(&db, &user.id, "( - \"", None).is_empty());
    assert!(search_ids(&db, &user.id, "-pommes", None).is_empty());

    // Exclusions & exact quoted phrases
    assert_eq!(search_ids(&db, &user.id, "tarte -pommes", None), vec![doc.id.clone()]);
    assert_eq!(search_ids(&db, &user.id, "\"tarte aux\"", None), vec![pommes.id.clone()]);

    // Negation with multiple OR terms: `(chat OR chien) NOT oiseau`
    let cat_bird = create_doc(&db, &user, Some("Chat et oiseau"));
    let dog_only = create_doc(&db, &user, Some("Chien fidèle"));
    let found = search_ids(&db, &user.id, "chat chien -oiseau", None);
    assert!(found.contains(&dog_only.id));
    assert!(!found.contains(&cat_bird.id));

    // Tag filtering before LIMIT 20
    for n in 1..=22 {
        create_doc(&db, &user, Some(&format!("Tarte n°{n}")));
    }
    let tag = tags::add_tag(&db, &user.id, &doc.id, "Desserts").unwrap().unwrap();
    assert_eq!(search_ids(&db, &user.id, "tarte", Some(&tag.id)), vec![doc.id.clone()]);
    assert!(search_ids(&db, &user.id, "statuts", Some(&tag.id)).is_empty());
    assert!(search_ids(&db, &user.id, "tarte", Some("not-a-uuid")).is_empty());
}

#[test]
fn search_respects_sharing_subdocuments_renames_and_deletion() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let other = confirmed_user(&db);
    let parent = create_doc(&db, &owner, Some("Cuisine"));
    let child = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    documents::rename_document(&db, &owner.id, &child.id, "Tarte au citron").unwrap();

    assert!(search_ids(&db, &other.id, "citron", None).is_empty());
    sharing::share_document(&db, &owner.id, &parent.id, &other.email, "viewer").unwrap();
    assert_eq!(search_ids(&db, &other.id, "citron", None), vec![child.id.clone()]);

    // Follows rename & body index
    documents::rename_document(&db, &owner.id, &child.id, "Gâteau au chocolat").unwrap();
    assert!(search_ids(&db, &other.id, "citron", None).is_empty());
    assert_eq!(search_ids(&db, &other.id, "chocolat", None), vec![child.id.clone()]);

    let now = now_iso();
    search::index_document(&db, &child.id, "Gâteau au chocolat", "Mélanger les œufs et le sucre", &now).unwrap();
    let hits = search::search_documents(&db, &owner.id, "oeuf sucres", None, None, None).unwrap();
    assert_eq!(hits.len(), 1);
    assert!(hits[0].snippet.iter().any(|s| matches!(s, SnippetSegment::Mark(m) if m == "œufs")));
    assert!(hits[0].snippet.iter().any(|s| matches!(s, SnippetSegment::Mark(m) if m == "sucre")));

    // Trashing & purging removes from search results
    trash::trash_document(&db, &owner.id, &parent.id).unwrap();
    assert!(search_ids(&db, &owner.id, "chocolat", None).is_empty());
    trash::purge_document(&db, &owner.id, &parent.id).unwrap();
    assert!(search_ids(&db, &owner.id, "chocolat", None).is_empty());
}

#[test]
fn snippet_segments_edge_cases() {
    // Empty when nothing matches
    assert!(search::build_snippet("rien ici", &[("chat".to_string(), false)]).is_empty());

    // Accents, case, and French irregular stem ("chevaux" -> "cheval")
    let chev = search::build_snippet("Des chevaux", &[("cheval".to_string(), false)]);
    assert!(chev.iter().any(|s| matches!(s, SnippetSegment::Mark(m) if m == "chevaux")));

    // Whole word does not match prefix-only word
    assert!(search::build_snippet("Un article", &[("art".to_string(), false)]).is_empty());

    // Prefix term matches only words starting with stem
    let pref = search::build_snippet("L'association et l'assiette", &[("associ".to_string(), true)]);
    assert!(pref.iter().any(|s| matches!(s, SnippetSegment::Mark(m) if m == "association")));
    assert!(!pref.iter().any(|s| matches!(s, SnippetSegment::Mark(m) if m == "assiette")));

    // Chooses the window holding the most distinct words
    let filler = "bla ".repeat(100);
    let text = format!("Le chat. {filler}Le chat et le chien.");
    let segs = search::build_snippet(
        &text,
        &[("chat".to_string(), false), ("chien".to_string(), false)],
    );
    assert!(segs.iter().any(|s| matches!(s, SnippetSegment::Mark(m) if m == "chat")));
    assert!(segs.iter().any(|s| matches!(s, SnippetSegment::Mark(m) if m == "chien")));

    // Bounds length even with a 10_000-byte unspaced token
    let huge = format!("Avant le mot chat/{} fin", "x".repeat(10_000));
    let bounded = search::build_snippet(&huge, &[("chat".to_string(), false)]);
    assert!(bounded.iter().any(|s| matches!(s, SnippetSegment::Mark(m) if m == "chat")));
    let total_bytes: usize = bounded
        .iter()
        .map(|s| match s {
            SnippetSegment::Plain(p) | SnippetSegment::Mark(p) => p.len(),
        })
        .sum();
    assert!(total_bytes < 260);
}
