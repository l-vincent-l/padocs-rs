use crate::{
    db::Db,
    domain::{
        documents,
        policy::{Action, Role, can},
        sharing,
    },
    tests::{confirmed_user, create_doc, unconfirmed_user},
};

#[test]
fn policy_what_each_role_may_do() {
    let cases = [
        (Some(Role::Owner), vec![Action::Read, Action::Write, Action::Share]),
        (Some(Role::Editor), vec![Action::Read, Action::Write]),
        (Some(Role::Viewer), vec![Action::Read]),
        (None, vec![]),
    ];
    for (role, allowed) in cases {
        for action in [Action::Read, Action::Write, Action::Share] {
            assert_eq!(can(role, action), allowed.contains(&action));
        }
    }
}

#[test]
fn share_gives_editor_read_and_write_and_viewer_read_only() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc = create_doc(&db, &owner, Some("Notes"));

    let editor = confirmed_user(&db);
    let m = sharing::share_document(&db, &owner.id, &doc.id, &editor.email, "editor").unwrap();
    assert_eq!(m.role, Role::Editor);
    let got = documents::get_document(&db, &editor.id, &doc.id).unwrap().unwrap();
    assert_eq!(got.role, Role::Editor);
    assert!(documents::rename_document(&db, &editor.id, &doc.id, "Renamed").unwrap().is_some());

    let viewer = confirmed_user(&db);
    sharing::share_document(&db, &owner.id, &doc.id, &viewer.email, "viewer").unwrap();
    let vgot = documents::get_document(&db, &viewer.id, &doc.id).unwrap().unwrap();
    assert_eq!(vgot.role, Role::Viewer);
    assert!(documents::rename_document(&db, &viewer.id, &doc.id, "Nope").unwrap().is_none());
}

#[test]
fn share_changes_role_case_insensitive_and_validations() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc = create_doc(&db, &owner, Some("Notes"));
    let member = confirmed_user(&db);

    // Case-insensitive email lookup
    sharing::share_document(&db, &owner.id, &doc.id, &member.email.to_uppercase(), "viewer").unwrap();
    sharing::share_document(&db, &owner.id, &doc.id, &member.email, "editor").unwrap();
    let members = sharing::list_members(&db, &owner.id, &doc.id).unwrap();
    assert_eq!(members.len(), 1);
    assert_eq!(members[0].role, Role::Editor);

    // Non-existent account
    assert_eq!(
        sharing::share_document(&db, &owner.id, &doc.id, "nobody@example.com", "viewer").unwrap_err(),
        "no_such_user"
    );

    // Unconfirmed account refused
    let unconf = unconfirmed_user(&db);
    assert_eq!(
        sharing::share_document(&db, &owner.id, &doc.id, &unconf.email, "viewer").unwrap_err(),
        "unconfirmed"
    );

    // Owner's own address refused
    assert_eq!(
        sharing::share_document(&db, &owner.id, &doc.id, &owner.email, "editor").unwrap_err(),
        "is_owner"
    );

    // Reserved to owner
    let third = confirmed_user(&db);
    assert_eq!(
        sharing::share_document(&db, &member.id, &doc.id, &third.email, "editor").unwrap_err(),
        "forbidden"
    );

    // Sharing leaves updated_at unchanged
    let before = documents::get_document(&db, &owner.id, &doc.id).unwrap().unwrap().updated_at;
    sharing::share_document(&db, &owner.id, &doc.id, &third.email, "viewer").unwrap();
    let after = documents::get_document(&db, &owner.id, &doc.id).unwrap().unwrap().updated_at;
    assert_eq!(before, after);
}

#[test]
fn list_members_change_role_and_remove_member() {
    let db = Db::open_in_memory().unwrap();
    let owner = confirmed_user(&db);
    let doc = create_doc(&db, &owner, Some("Notes"));
    let member = confirmed_user(&db);
    let stranger = confirmed_user(&db);

    let m = sharing::share_document(&db, &owner.id, &doc.id, &member.email, "viewer").unwrap();
    assert_eq!(sharing::list_members(&db, &owner.id, &doc.id).unwrap().len(), 1);
    assert!(sharing::list_members(&db, &stranger.id, &doc.id).unwrap().is_empty());

    // Change role
    sharing::change_member_role(&db, &owner.id, &m.id, "editor").unwrap();
    assert_eq!(
        documents::get_document(&db, &member.id, &doc.id).unwrap().unwrap().role,
        Role::Editor
    );
    sharing::change_member_role(&db, &owner.id, &m.id, "viewer").unwrap();
    assert_eq!(
        documents::get_document(&db, &member.id, &doc.id).unwrap().unwrap().role,
        Role::Viewer
    );

    // Member cannot change own role or invalid roles
    assert!(sharing::change_member_role(&db, &member.id, &m.id, "editor").is_err());
    for bad in ["owner", "", "nope"] {
        assert!(sharing::change_member_role(&db, &owner.id, &m.id, bad).is_err());
    }

    // Remove member
    assert!(sharing::remove_member(&db, &member.id, &m.id).is_err());
    sharing::remove_member(&db, &owner.id, &m.id).unwrap();
    assert!(documents::get_document(&db, &member.id, &doc.id).unwrap().is_none());
}

#[test]
fn inherited_owner_cannot_add_sub_document_owner_as_member() {
    let db = Db::open_in_memory().unwrap();
    let parent_owner = confirmed_user(&db);
    let parent = create_doc(&db, &parent_owner, Some("Parent"));
    let editor = confirmed_user(&db);
    sharing::share_document(&db, &parent_owner.id, &parent.id, &editor.email, "editor").unwrap();

    let child = documents::create_sub_document(&db, &editor.id, &parent.id).unwrap().unwrap();
    assert_eq!(
        sharing::share_document(&db, &parent_owner.id, &child.id, &editor.email, "viewer")
            .unwrap_err(),
        "is_owner"
    );
    assert!(sharing::list_members(&db, &parent_owner.id, &child.id).unwrap().is_empty());
}
