//! Who is in a parish: the question before joining one (#101), and the admins' members and invite
//! links (#98).
use serde::Deserialize;

use super::{Parish, State, Want};

#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct Member {
    pub sub: String,
    #[serde(default)]
    pub name: String,
    pub role: String,
}

/// An invite link that still works. `id` names it for revoking; it is not the link.
#[derive(Clone, Debug, Default, PartialEq, Eq, Deserialize)]
pub struct InviteLink {
    pub id: String,
    pub expires: i64,
    pub uses_left: i32,
    /// Set by the browser half, which knows the time.
    #[serde(skip)]
    pub days_left: i64,
}

/// One parish's members and links, as its admin asked for them.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct People {
    pub parish: String,
    pub members: Vec<Member>,
    pub invites: Vec<InviteLink>,
}

/// Asks before the parish an invite link names is joined.
pub(super) fn join_prompt(ui: &mut egui::Ui, st: &mut State) {
    let Some((token, parish)) = st.join.clone() else { return };
    ui.label(egui::RichText::new(format!("You've been invited to “{parish}”. Join it?")).strong());
    ui.label(egui::RichText::new("Its members will see your name, and you'll see the templates they share. Join only a parish you know.").small());
    ui.horizontal(|ui| {
        if ui.button("Join").clicked() {
            st.join = None;
            st.invite = None;
            st.want(Want::AcceptInvite(token));
        }
        if ui.button("Not now").clicked() {
            st.join = None;
            st.invite = None;
        }
    });
    ui.separator();
}

/// For an admin: a button that shows the parish's members and links, and the two lists.
pub(super) fn manage(ui: &mut egui::Ui, st: &mut State, p: &Parish) {
    if !p.is_admin() {
        return;
    }
    if st.people.as_ref().is_none_or(|l| l.parish != p.id) {
        if ui.small_button("Members and links").on_hover_text(format!("Who is in {}, and its invite links", p.name)).clicked() {
            st.confirm_remove = None;
            st.want(Want::LoadPeople(p.id.clone()));
        }
        return;
    }
    let Some(people) = st.people.clone() else { return };
    ui.indent(&p.id, |ui| {
        members(ui, st, &people);
        invites(ui, st, &people);
        if ui.small_button("Hide").clicked() {
            st.people = None;
        }
    });
}

fn members(ui: &mut egui::Ui, st: &mut State, people: &People) {
    for m in &people.members {
        let name = if m.name.is_empty() { "Someone without a name" } else { &m.name };
        ui.horizontal(|ui| {
            ui.label(name);
            ui.label(egui::RichText::new(&m.role).small());
            if m.role != "admin" && ui.small_button("Remove").on_hover_text(format!("Remove {name}")).clicked() {
                st.confirm_remove = Some((m.sub.clone(), name.to_string()));
            }
        });
    }
    let Some((sub, name)) = st.confirm_remove.clone() else { return };
    let words = format!("Remove {name}? They lose the parish's templates, and its invite links stop working.");
    ui.label(egui::RichText::new(words).strong());
    ui.horizontal(|ui| {
        if ui.button("Remove them").clicked() {
            st.confirm_remove = None;
            st.want(Want::RemoveMember { parish: people.parish.clone(), sub });
        }
        if ui.button("Keep them").clicked() {
            st.confirm_remove = None;
        }
    });
}

fn invites(ui: &mut egui::Ui, st: &mut State, people: &People) {
    if people.invites.is_empty() {
        ui.label(egui::RichText::new("No invite links are open.").small());
    }
    for i in &people.invites {
        ui.horizontal(|ui| {
            ui.label(format!("Invite link: {} days and {} uses left", i.days_left, i.uses_left));
            if ui.small_button("Revoke").clicked() {
                st.want(Want::RevokeInvite { parish: people.parish.clone(), id: i.id.clone() });
            }
        });
    }
}

#[cfg(test)]
mod tests {
    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    use super::*;

    fn screen(st: State, role: &str) -> Harness<'static, State> {
        let p = Parish { id: "p1".into(), name: "St Brigid's".into(), role: role.into() };
        let mut h = Harness::builder().with_size(egui::vec2(900.0, 700.0)).allow_missing_glyphs().build_ui_state(
            move |ui, st: &mut State| {
                join_prompt(ui, st);
                manage(ui, st, &p);
            },
            st,
        );
        h.run();
        h
    }

    fn press(h: &mut Harness<'_, State>, label: &str) {
        h.get_by_label(label).click();
        h.run();
    }

    fn invited() -> State {
        State { invite: Some("tok".into()), join: Some(("tok".into(), "St Brigid's".into())), ..Default::default() }
    }

    #[test]
    fn a_parish_is_joined_only_on_a_yes() {
        let mut h = screen(invited(), "member");
        assert!(h.query_by_label_contains("invited to “St Brigid's”").is_some());
        assert_eq!(h.state().wants, vec![]);
        press(&mut h, "Join");
        assert_eq!(h.state().wants, vec![Want::AcceptInvite("tok".into())]);
        assert!(h.state().invite.is_none() && h.state().join.is_none());

        let mut h = screen(invited(), "member");
        press(&mut h, "Not now");
        assert_eq!(h.state().wants, vec![]);
        assert!(h.state().invite.is_none() && h.state().join.is_none());
    }

    #[test]
    fn only_an_admin_is_offered_the_members() {
        assert!(screen(State::default(), "member").query_by_label("Members and links").is_none());
        let mut h = screen(State::default(), "admin");
        press(&mut h, "Members and links");
        assert_eq!(h.state().wants, vec![Want::LoadPeople("p1".into())]);
    }

    fn loaded() -> State {
        let member = |sub: &str, name: &str, role: &str| Member { sub: sub.into(), name: name.into(), role: role.into() };
        State {
            people: Some(People {
                parish: "p1".into(),
                members: vec![member("a", "Ann", "admin"), member("b", "Bob", "member")],
                invites: vec![InviteLink { id: "h1".into(), uses_left: 24, days_left: 13, ..Default::default() }],
            }),
            ..Default::default()
        }
    }

    #[test]
    fn a_member_is_removed_after_a_yes_and_a_link_is_revoked() {
        let mut h = screen(loaded(), "admin");
        press(&mut h, "Remove");
        assert_eq!(h.state().wants, vec![], "nothing happens on the first click");
        press(&mut h, "Keep them");
        press(&mut h, "Remove");
        press(&mut h, "Remove them");
        assert_eq!(h.state().wants, vec![Want::RemoveMember { parish: "p1".into(), sub: "b".into() }]);
        h.state_mut().wants.clear();
        press(&mut h, "Revoke");
        assert_eq!(h.state().wants, vec![Want::RevokeInvite { parish: "p1".into(), id: "h1".into() }]);
        press(&mut h, "Hide");
        assert!(h.state().people.is_none());
    }
}
