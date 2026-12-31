use crate::{
    db::Db,
    domain::{
        documents,
        policy::Role,
        sharing, trash, tree,
    },
    tests::{confirmed_user, confirmed_user_with_email, create_doc},
};

#[test]
fn sub_document_creation_and_inheritance() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let parent = create_doc(&db, &owner, Some("Projet"));
    let child = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    let grandchild = documents::create_sub_document(&db, &owner.id, &child.id).unwrap().unwrap();

    assert_eq!(child.parent_id.as_deref(), Some(parent.id.as_str()));
    assert_eq!(child.owner_id, owner.id);

    // Viewer & stranger cannot create sub-document
    let viewer = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &parent.id, &viewer.email, "viewer").unwrap();
    assert!(documents::create_sub_document(&db, &viewer.id, &parent.id).unwrap().is_none());
    let stranger = confirmed_user(&db);
    assert!(documents::create_sub_document(&db, &stranger.id, &parent.id).unwrap().is_none());

    // Descendants inherit access
    let editor = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &parent.id, &editor.email, "editor").unwrap();
    assert_eq!(
        documents::get_document(&db, &editor.id, &grandchild.id).unwrap().unwrap().role,
        Role::Editor
    );
    assert!(documents::get_document(&db, &stranger.id, &grandchild.id).unwrap().is_none());

    // Best role wins across ancestors
    let member = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &parent.id, &member.email, "viewer").unwrap();
    sharing::share_document(&db, &owner.id, &child.id, &member.email, "editor").unwrap();
    assert_eq!(documents::get_document(&db, &member.id, &parent.id).unwrap().unwrap().role, Role::Viewer);
    assert_eq!(documents::get_document(&db, &member.id, &child.id).unwrap().unwrap().role, Role::Editor);

    // Access to sub-document does not grant parent; ancestors filter unreadable parents
    let sub_only = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &child.id, &sub_only.email, "viewer").unwrap();
    assert!(documents::get_document(&db, &sub_only.id, &parent.id).unwrap().is_none());
    assert!(documents::get_document(&db, &sub_only.id, &grandchild.id).unwrap().is_some());
    assert!(tree::list_ancestors(&db, &sub_only.id, &child).unwrap().is_empty());
    let vis_anc = tree::list_ancestors(&db, &sub_only.id, &grandchild).unwrap();
    assert_eq!(vis_anc.len(), 1);
    assert_eq!(vis_anc[0].id, child.id);

    // Ancestors ordered from root down
    let owner_anc: Vec<String> = tree::list_ancestors(&db, &owner.id, &grandchild)
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(owner_anc, vec![parent.id, child.id]);
}

#[test]
fn list_children_roles_and_excludes_trash() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let parent = create_doc(&db, &owner, Some("Projet"));
    let child = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    let grandchild = documents::create_sub_document(&db, &owner.id, &child.id).unwrap().unwrap();

    let viewer = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &parent.id, &viewer.email, "viewer").unwrap();
    sharing::share_document(&db, &owner.id, &grandchild.id, &viewer.email, "editor").unwrap();

    let children = tree::list_children(&db, &viewer.id, &parent.id, Role::Viewer).unwrap();
    assert_eq!(children.len(), 1);
    assert_eq!(children[0].id, child.id);
    assert_eq!(children[0].role, Role::Viewer);
    assert!(children[0].has_children);

    let gchildren = tree::list_children(&db, &viewer.id, &child.id, Role::Viewer).unwrap();
    assert_eq!(gchildren.len(), 1);
    assert_eq!(gchildren[0].role, Role::Editor);
    assert!(!gchildren[0].has_children);

    trash::trash_document(&db, &owner.id, &grandchild.id).unwrap();
    assert!(tree::list_children(&db, &owner.id, &child.id, Role::Owner).unwrap().is_empty());
}

#[test]
fn move_document_permissions_root_and_cycles() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let parent = create_doc(&db, &owner, Some("Projet"));
    let child = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    let grandchild = documents::create_sub_document(&db, &owner.id, &child.id).unwrap().unwrap();
    let other = create_doc(&db, &owner, Some("Autre"));

    // Move under another parent
    tree::move_document(&db, &owner.id, &child.id, Some(&other.id)).unwrap();
    let anc: Vec<String> = tree::list_ancestors(&db, &owner.id, &grandchild)
        .unwrap()
        .into_iter()
        .map(|d| d.id)
        .collect();
    assert_eq!(anc, vec![other.id.clone(), child.id.clone()]);

    // Move to root
    tree::move_document(&db, &owner.id, &child.id, None).unwrap();
    assert!(documents::get_document(&db, &owner.id, &child.id).unwrap().unwrap().parent_id.is_none());

    // Refuse self or descendant cycle
    assert_eq!(tree::move_document(&db, &owner.id, &child.id, Some(&child.id)), Err("cycle"));
    assert_eq!(tree::move_document(&db, &owner.id, &child.id, Some(&grandchild.id)), Err("cycle"));

    // Editor cannot move; cannot move under viewer-only parent
    let editor = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &other.id, &editor.email, "editor").unwrap();
    let ed_doc = create_doc(&db, &editor, Some("Ed"));
    let sub_under_other = documents::create_sub_document(&db, &owner.id, &other.id).unwrap().unwrap();
    assert_eq!(
        tree::move_document(&db, &editor.id, &sub_under_other.id, Some(&ed_doc.id)),
        Err("forbidden")
    );

    let reader_target = create_doc(&db, &editor, Some("ReadOnly"));
    sharing::share_document(&db, &editor.id, &reader_target.id, &owner.email, "viewer").unwrap();
    assert_eq!(
        tree::move_document(&db, &owner.id, &sub_under_other.id, Some(&reader_target.id)),
        Err("forbidden")
    );

    // Moving to root requires direct ownership, not inherited ownership
    let sub_owned_by_editor =
        documents::create_sub_document(&db, &editor.id, &other.id).unwrap().unwrap();
    assert_eq!(
        documents::get_document(&db, &owner.id, &sub_owned_by_editor.id).unwrap().unwrap().role,
        Role::Owner
    );
    assert_eq!(
        tree::move_document(&db, &owner.id, &sub_owned_by_editor.id, None),
        Err("forbidden")
    );
    tree::move_document(&db, &editor.id, &sub_owned_by_editor.id, None).unwrap();
}

#[test]
fn list_inherited_accesses_best_role_and_hides_unreadable_ancestors() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let parent = create_doc(&db, &owner, Some("Parent"));
    let child = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    let grandchild = documents::create_sub_document(&db, &owner.id, &child.id).unwrap().unwrap();

    let editor = confirmed_user_with_email(&db, "a-editor@example.com");
    let viewer = confirmed_user_with_email(&db, "b-viewer@example.com");
    sharing::share_document(&db, &owner.id, &parent.id, &editor.email, "viewer").unwrap();
    sharing::share_document(&db, &owner.id, &child.id, &editor.email, "editor").unwrap();
    sharing::share_document(&db, &owner.id, &parent.id, &viewer.email, "viewer").unwrap();

    let gc_doc = documents::get_document(&db, &owner.id, &grandchild.id).unwrap().unwrap();
    let inherited = sharing::list_inherited_accesses(&db, &owner.id, &gc_doc).unwrap();
    assert_eq!(inherited.len(), 3);
    assert_eq!(inherited[0].email, "a-editor@example.com");
    assert_eq!(inherited[0].role, Role::Editor);
    assert_eq!(inherited[0].from_id.as_deref(), Some(child.id.as_str()));
    assert_eq!(inherited[1].email, "b-viewer@example.com");
    assert_eq!(inherited[1].role, Role::Viewer);
    assert_eq!(inherited[1].from_id.as_deref(), Some(parent.id.as_str()));

    // Unreadable ancestor is hidden for sub-doc owner
    let member = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &child.id, &member.email, "editor").unwrap();
    let own = documents::create_sub_document(&db, &member.id, &child.id).unwrap().unwrap();
    let own_doc = documents::get_document(&db, &member.id, &own.id).unwrap().unwrap();
    let member_inherited = sharing::list_inherited_accesses(&db, &member.id, &own_doc).unwrap();
    let viewer_acc = member_inherited.iter().find(|a| a.user_id == viewer.id).unwrap();
    assert_eq!(viewer_acc.role, Role::Viewer);
    assert!(viewer_acc.from_id.is_none());
}

#[test]
fn order_place_document_before_after_cross_parent_and_permissions() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let parent = create_doc(&db, &owner, Some("Projet"));
    let a = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    let b = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();
    let c = documents::create_sub_document(&db, &owner.id, &parent.id).unwrap().unwrap();

    assert_eq!([a.position, b.position, c.position], [Some(0), Some(1), Some(2)]);

    let order = |pid: &str| -> Vec<String> {
        tree::list_children(&db, &owner.id, pid, Role::Owner)
            .unwrap()
            .into_iter()
            .map(|d| d.id)
            .collect()
    };

    tree::place_document(&db, &owner.id, &c.id, &a.id, "before").unwrap();
    assert_eq!(order(&parent.id), vec![c.id.clone(), a.id.clone(), b.id.clone()]);

    tree::place_document(&db, &owner.id, &c.id, &b.id, "after").unwrap();
    assert_eq!(order(&parent.id), vec![a.id.clone(), b.id.clone(), c.id.clone()]);

    tree::place_document(&db, &owner.id, &a.id, &b.id, "after").unwrap();
    assert_eq!(order(&parent.id), vec![b.id.clone(), a.id.clone(), c.id.clone()]);

    // Cross-parent move at exact sibling position
    let other = create_doc(&db, &owner, Some("Autre"));
    let x = documents::create_sub_document(&db, &owner.id, &other.id).unwrap().unwrap();
    tree::place_document(&db, &owner.id, &x.id, &a.id, "before").unwrap();
    assert_eq!(order(&parent.id), vec![b.id.clone(), x.id.clone(), a.id.clone(), c.id.clone()]);

    // Editor can reorder siblings under shared parent, but cannot move them elsewhere
    let editor = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &parent.id, &editor.email, "editor").unwrap();
    tree::place_document(&db, &editor.id, &c.id, &b.id, "before").unwrap();
    assert_eq!(order(&parent.id)[0], c.id);

    let ed_other = create_doc(&db, &editor, Some("EdOther"));
    let ed_child = documents::create_sub_document(&db, &editor.id, &ed_other.id).unwrap().unwrap();
    assert_eq!(
        tree::place_document(&db, &editor.id, &a.id, &ed_child.id, "after"),
        Err("forbidden")
    );

    // Viewer/stranger cannot reorder; root documents have no order; self/cycle rejected
    let viewer = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &parent.id, &viewer.email, "viewer").unwrap();
    assert_eq!(tree::place_document(&db, &viewer.id, &c.id, &a.id, "before"), Err("forbidden"));
    assert_eq!(tree::place_document(&db, &owner.id, &other.id, &parent.id, "after"), Err("forbidden"));
    assert_eq!(tree::place_document(&db, &owner.id, &a.id, &a.id, "after"), Err("invalid"));
    let aa = documents::create_sub_document(&db, &owner.id, &a.id).unwrap().unwrap();
    assert_eq!(tree::place_document(&db, &owner.id, &a.id, &aa.id, "before"), Err("cycle"));
}
