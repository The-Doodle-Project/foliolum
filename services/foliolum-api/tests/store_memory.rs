//! The in-memory store's own behaviour, which the other tests lean on.
use foliolum_api::limits::TEMPLATES_PER_PARISH;
use foliolum_api::store::{Guarded, InviteError, Memory, Role, Saved, Store};

#[test]
fn roles_round_trip_through_their_names() {
    assert_eq!(Role::Admin.as_str(), "admin");
    assert_eq!(Role::Member.as_str(), "member");
    assert_eq!(Role::parse("admin"), Some(Role::Admin));
    assert_eq!(Role::parse("member"), Some(Role::Member));
    assert_eq!(Role::parse("owner"), None);
    assert_eq!(Role::parse(""), None);
}

#[tokio::test]
async fn memberships_and_parish_counts_are_per_person() {
    let s = Memory::default();
    s.upsert_user("a", "a@x", "Ann").await.unwrap();
    assert_eq!(s.parishes_created("a").await.unwrap(), 0);
    let p2 = s.create_parish("a", "B parish").await.unwrap();
    let p1 = s.create_parish("a", "A parish").await.unwrap();
    s.create_parish("b", "Other").await.unwrap();
    assert_eq!(s.parishes_created("a").await.unwrap(), 2);
    assert_eq!(s.parishes_created("b").await.unwrap(), 1);
    assert_eq!(s.parishes_created("nobody").await.unwrap(), 0);
    let m = s.memberships("a").await.unwrap();
    assert_eq!(m, vec![p1, p2]);
    assert!(m.iter().all(|x| x.role == Role::Admin));
    assert_eq!(s.memberships("nobody").await.unwrap(), vec![]);
}

#[tokio::test]
async fn an_invite_ends_when_it_expires_or_runs_out() {
    let s = Memory::default();
    let p = s.create_parish("a", "St Brigid's").await.unwrap();
    s.create_invite(p.id, "a", [1; 32], 1000, 2).await.unwrap();
    let joined = s.accept_invite([1; 32], "b", 999).await.unwrap();
    assert_eq!((joined.id, joined.role), (p.id, Role::Member));
    // Already an admin: stays one, and still uses the invite.
    assert_eq!(s.accept_invite([1; 32], "a", 999).await.unwrap().role, Role::Admin);
    assert!(matches!(s.accept_invite([1; 32], "c", 999).await, Err(InviteError::Gone)), "used up");
    assert_eq!(s.role("c", p.id).await.unwrap(), None);

    // Plenty of uses left, but it has expired (at the moment it expires, too).
    s.create_invite(p.id, "a", [2; 32], 1000, 25).await.unwrap();
    assert!(matches!(s.accept_invite([2; 32], "c", 1000).await, Err(InviteError::Gone)));
    assert!(matches!(s.accept_invite([2; 32], "c", 5000).await, Err(InviteError::Gone)));
    // Not expired but no uses: gone.
    s.create_invite(p.id, "a", [3; 32], 1000, 0).await.unwrap();
    assert!(matches!(s.accept_invite([3; 32], "c", 1).await, Err(InviteError::Gone)));
    // One use is one use.
    s.create_invite(p.id, "a", [4; 32], 1000, 1).await.unwrap();
    assert!(s.accept_invite([4; 32], "c", 1).await.is_ok());
    assert!(matches!(s.accept_invite([4; 32], "d", 1).await, Err(InviteError::Gone)));
    assert!(matches!(s.accept_invite([9; 32], "d", 1).await, Err(InviteError::Gone)), "unknown");
}

#[tokio::test]
async fn a_template_name_is_unique_within_its_parish_only() {
    let s = Memory::default();
    let (p, q) = (s.create_parish("a", "P").await.unwrap().id, s.create_parish("a", "Q").await.unwrap().id);
    let first = s.put_template(p, "a", "Bulletin", b"1", 10, true).await.unwrap().id().unwrap();
    let other_parish = s.put_template(q, "a", "Bulletin", b"2", 11, true).await.unwrap().id().unwrap();
    let other_name = s.put_template(p, "a", "Flyer", b"3", 12, true).await.unwrap().id().unwrap();
    assert_ne!(first, other_parish);
    assert_ne!(first, other_name);
    assert_eq!(s.put_template(p, "a", "Bulletin", b"4", 13, true).await.unwrap().id().unwrap(), first);
    assert_eq!(s.template(first).await.unwrap().unwrap().document, b"4");
    assert_eq!(s.template(other_parish).await.unwrap().unwrap().document, b"2");
    assert_eq!(s.templates(p).await.unwrap().len(), 2);
}

#[tokio::test]
async fn deleting_a_template_removes_it() {
    let s = Memory::default();
    let p = s.create_parish("a", "P").await.unwrap().id;
    let id = s.put_template(p, "a", "Bulletin", b"1", 10, true).await.unwrap().id().unwrap();
    let keep = s.put_template(p, "a", "Flyer", b"1", 10, true).await.unwrap().id().unwrap();
    assert!(!s.delete_template(id, "someone-else", false).await.unwrap());
    assert!(s.delete_template(id, "a", false).await.unwrap());
    assert!(s.template(id).await.unwrap().is_none());
    assert!(!s.delete_template(id, "a", true).await.unwrap());
    assert!(s.template(keep).await.unwrap().is_some());
    assert_eq!(s.templates(p).await.unwrap().len(), 1);
    assert!(s.ready().await);
}

#[tokio::test]
async fn only_an_admin_of_the_parish_makes_an_invite() {
    let s = Memory::default();
    let p = s.create_parish("a", "P").await.unwrap();
    let q = s.create_parish("z", "Q").await.unwrap();
    s.create_invite(p.id, "a", [1; 32], 1000, 1).await.unwrap();
    s.make_admin(p.id, "b2");
    s.create_invite(p.id, "b2", [5; 32], 1000, 1).await.unwrap();
    s.accept_invite([1; 32], "m", 1).await.unwrap();
    // A plain member, someone outside, and an admin of some other parish are all refused, and no invite is left.
    for (who, hash) in [("m", [2; 32]), ("nobody", [3; 32]), ("z", [4; 32])] {
        assert!(matches!(s.create_invite(p.id, who, hash, 1000, 1).await, Err(Guarded::Refused)), "{who}");
        assert!(matches!(s.accept_invite(hash, "c", 1).await, Err(InviteError::Gone)), "{who} left an invite behind");
    }
    assert!(s.create_invite(q.id, "z", [6; 32], 1000, 1).await.is_ok());
}

#[tokio::test]
async fn the_last_admin_cannot_leave_but_anyone_else_can() {
    let s = Memory::default();
    let p = s.create_parish("a", "P").await.unwrap().id;
    s.create_invite(p, "a", [1; 32], 1000, 5).await.unwrap();
    s.accept_invite([1; 32], "m", 1).await.unwrap();
    assert!(matches!(s.leave("a", p).await, Err(Guarded::Refused)));
    assert_eq!(s.role("a", p).await.unwrap(), Some(Role::Admin));
    s.leave("m", p).await.unwrap();
    assert_eq!(s.role("m", p).await.unwrap(), None);
    s.accept_invite([1; 32], "m", 1).await.unwrap();
    s.make_admin(p, "m");
    s.leave("a", p).await.unwrap();
    assert!(matches!(s.leave("m", p).await, Err(Guarded::Refused)));
    // Someone who is not in the parish at all just has nothing to leave.
    s.leave("nobody", p).await.unwrap();
}

/// #98: the write itself refuses to replace someone else's template, unless an admin is saving.
#[tokio::test]
async fn only_the_saver_or_an_admin_replaces_a_template() {
    let s = Memory::default();
    let p = s.create_parish("a", "P").await.unwrap().id;
    let id = s.put_template(p, "a", "Bulletin", b"1", 10, false).await.unwrap().id().unwrap();
    assert_eq!(s.put_template(p, "b", "Bulletin", b"2", 11, false).await.unwrap(), Saved::NotTheirs);
    assert_eq!(s.template(id).await.unwrap().unwrap().document, b"1");
    assert_eq!(s.put_template(p, "a", "Bulletin", b"3", 12, false).await.unwrap(), Saved::As(id));
    assert_eq!(s.put_template(p, "b", "Bulletin", b"4", 13, true).await.unwrap(), Saved::As(id));
}

/// #93: a name that is an email (written by an older build) is never returned to other members.
#[tokio::test]
async fn an_email_stored_as_a_name_is_not_returned() {
    let s = Memory::default();
    s.upsert_user("a", "a@x.org", "a@x.org").await.unwrap(); // scan:allow (made-up fixture)
    let p = s.create_parish("a", "P").await.unwrap().id;
    s.put_template(p, "a", "Bulletin", b"1", 10, true).await.unwrap().id().unwrap();
    assert_eq!(s.templates(p).await.unwrap()[0].saved_by, "");
}

#[tokio::test]
async fn a_full_parish_takes_no_new_name_but_replaces_and_other_parishes_are_apart() {
    let s = Memory::default();
    let (p, q) = (s.create_parish("a", "P").await.unwrap().id, s.create_parish("a", "Q").await.unwrap().id);
    for i in 0..TEMPLATES_PER_PARISH {
        assert!(s.put_template(p, "a", &format!("t{i}"), b"1", 10, true).await.unwrap().id().is_some());
    }
    assert_eq!(s.put_template(p, "a", "more", b"1", 10, true).await.unwrap(), Saved::Full);
    assert!(s.put_template(p, "a", "t0", b"2", 11, true).await.unwrap().id().is_some());
    assert!(s.put_template(q, "a", "more", b"1", 10, true).await.unwrap().id().is_some());
}
