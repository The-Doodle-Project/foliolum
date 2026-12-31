//! The parish's shared templates: the start screen's section and "Share with your parish".
use super::{Parish, State, TemplateInfo, Want, field, retry_loading, state};

/// "Save as parish template": which parish and what name.
#[derive(Default)]
pub struct SaveDialog {
    pub open: bool,
    /// The templates list is to be fetched again.
    stale: bool,
    parish: String,
    pub(super) name: String,
}

impl SaveDialog {
    pub fn open_for(&mut self, title: &str) {
        self.open = true;
        self.stale = true;
        self.name = title.trim_end_matches(".pub").trim_end_matches(".designcraft").to_string();
    }

    /// Draws the dialog; returns (parish id, name) when the person presses Save.
    pub fn show(&mut self, ctx: &egui::Context) -> Option<(String, String)> {
        self.show_in(ctx, &mut state())
    }

    fn show_in(&mut self, ctx: &egui::Context, st: &mut State) -> Option<(String, String)> {
        if !self.open {
            return None;
        }
        let mut open = true;
        let mut out = None;
        egui::Window::new("Share with your parish")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(420.0)
            .pivot(egui::Align2::CENTER_TOP)
            .default_pos(ctx.content_rect().center_top() + egui::vec2(0.0, 140.0))
            .show(ctx, |ui| out = self.contents(ui, st));
        self.open = open;
        out
    }

    fn contents(&mut self, ui: &mut egui::Ui, st: &mut State) -> Option<(String, String)> {
        if !st.signed_in() {
            ui.label("Sign in first: parish templates are shared through your parish.");
            if ui.button("Sign in…").clicked() {
                st.open = true;
            }
            return None;
        }
        if st.parishes().is_empty() {
            ui.label("Start or join a parish first.");
            if ui.button("Your parish…").clicked() {
                st.open = true;
            }
            return None;
        }
        // The list as it is now, so that a name already taken is known before saving.
        if std::mem::take(&mut self.stale) || st.templates.is_none() {
            st.want(Want::LoadTemplates);
        }
        self.form(ui, st)
    }

    fn form(&mut self, ui: &mut egui::Ui, st: &mut State) -> Option<(String, String)> {
        ui.label("Everyone in the parish can open it from the start screen. Saving again under the same name replaces it.");
        ui.add_space(4.0);
        self.pick_parish(ui, st.parishes(), &st.last_parish);
        field(ui, "Template name", &mut self.name, false);
        let taken = self.taken(st);
        if let Some((name, may_replace)) = &taken {
            let words = if *may_replace {
                format!("“{name}” is already in this parish. Saving will replace it for everyone, and the old one can't be brought back.")
            } else {
                format!("Someone else saved “{name}”. Pick another name, or ask a parish admin to replace it.")
            };
            ui.label(egui::RichText::new(words).strong());
        }
        if st.loading_templates {
            ui.label(egui::RichText::new("Checking the parish's templates…").small());
        }
        let ready = !self.parish.is_empty()
            && !self.name.trim().is_empty()
            && st.busy.is_none()
            && !st.loading_templates
            && taken.as_ref().is_none_or(|(_, may)| *may);
        let button = if taken.is_some() { "Replace it" } else { "Save to the parish" };
        let pressed = ui.add_enabled(ready, egui::Button::new(button)).clicked();
        if let Some(b) = &st.busy {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label(b.as_str());
            });
        }
        if !st.message.is_empty() {
            ui.label(egui::RichText::new(st.message.as_str()).small());
        }
        pressed.then(|| (self.parish.clone(), self.name.trim().to_string()))
    }

    /// With several parishes the person chooses, or gets the one they saved to last: never just the
    /// first by name, where a look-alike could sit (#101).
    fn pick_parish(&mut self, ui: &mut egui::Ui, parishes: &[Parish], last: &str) {
        let known = |id: &str| parishes.iter().any(|p| p.id == id);
        if !known(&self.parish) {
            self.parish = match parishes {
                [only] => only.id.clone(),
                _ if known(last) => last.to_string(),
                _ => String::new(),
            };
        }
        if parishes.len() < 2 {
            return;
        }
        let label = |p: &Parish| format!("{} ({})", p.name, p.role);
        ui.horizontal(|ui| {
            let l = ui.label("Parish");
            let current = parishes.iter().find(|p| p.id == self.parish).map(label).unwrap_or_else(|| "Choose a parish".into());
            let pick = egui::ComboBox::from_id_salt("template_parish").selected_text(current).show_ui(ui, |ui| {
                for p in parishes {
                    ui.selectable_value(&mut self.parish, p.id.clone(), label(p));
                }
            });
            pick.response.labelled_by(l.id);
        });
    }

    /// The chosen parish's template that already has the typed name, and whether this person may
    /// replace it (they saved it last, or they are an admin).
    fn taken(&self, st: &State) -> Option<(String, bool)> {
        let name = self.name.trim();
        let t = st.templates.as_ref()?.get(&self.parish)?.iter().find(|t| t.name == name)?;
        let admin = st.parishes().iter().any(|p| p.id == self.parish && p.is_admin());
        Some((t.name.clone(), admin || t.mine))
    }
}

/// The start screen's parish section: sign in, or the parish's shared templates.
pub fn start_section(ui: &mut egui::Ui) {
    section(ui, &mut state());
}

fn section(ui: &mut egui::Ui, st: &mut State) {
    let t = designcraft_ui_egui::theme::Tokens::get(ui.ctx());
    ui.add_space(16.0);
    ui.horizontal(|ui| {
        ui.label(egui::RichText::new("Your parish's templates").size(15.0).strong().color(t.text_strong));
        let label = if st.signed_in() { "Your parish…" } else { "Sign in…" };
        if ui.small_button(label).clicked() {
            st.open = true;
        }
    });
    if !st.signed_in() {
        ui.label(egui::RichText::new("Sign in to open the templates your parish shares.").small());
        return;
    }
    if st.me.is_none() {
        retry_loading(ui, st);
        return;
    }
    let parishes = st.parishes().to_vec();
    if parishes.is_empty() {
        ui.label(egui::RichText::new("Start or join a parish to share templates.").small());
        return;
    }
    let Some(all) = st.templates.clone() else {
        st.want(Want::LoadTemplates);
        ui.spinner();
        return;
    };
    let mut any = false;
    for p in &parishes {
        let list = all.get(&p.id).map(Vec::as_slice).unwrap_or_default();
        if list.is_empty() {
            continue;
        }
        any = true;
        if parishes.len() > 1 {
            ui.label(egui::RichText::new(&p.name).strong());
        }
        ui.horizontal_wrapped(|ui| buttons(ui, st, p, list));
    }
    confirm_delete(ui, st);
    if !any {
        ui.label(egui::RichText::new("No shared templates yet. Open a document and choose File > Share with parish.").small());
    }
    if ui.small_button("Refresh").clicked() {
        st.want(Want::LoadTemplates);
    }
}

/// A button to open each of a parish's templates, and to delete those this person may.
fn buttons(ui: &mut egui::Ui, st: &mut State, p: &Parish, list: &[TemplateInfo]) {
    for t in list {
        let by = crate::names::saved_by_line(&t.saved_by);
        if ui.button(&t.name).on_hover_text(by).clicked() {
            st.want(Want::OpenTemplate { id: t.id.clone(), name: t.name.clone() });
        }
        if (p.is_admin() || t.mine) && ui.small_button("Delete").on_hover_text(format!("Delete {}", t.name)).clicked() {
            st.confirm_delete = Some((t.id.clone(), t.name.clone()));
        }
    }
}

/// Asks before a shared template is deleted.
fn confirm_delete(ui: &mut egui::Ui, st: &mut State) {
    let Some((id, name)) = st.confirm_delete.clone() else { return };
    ui.label(egui::RichText::new(format!("Delete “{name}” for everyone in the parish? This can't be undone.")).strong());
    ui.horizontal(|ui| {
        if ui.button("Delete it").clicked() {
            st.confirm_delete = None;
            st.want(Want::DeleteTemplate(id));
        }
        if ui.button("Keep it").clicked() {
            st.confirm_delete = None;
        }
    });
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;

    use egui_kittest::Harness;
    use egui_kittest::kittest::Queryable as _;

    use super::*;
    use crate::account::{Me, Tokens};

    /// Signed in to one parish that keeps "Bulletin", saved by someone else.
    fn parish(role: &str) -> State {
        let bulletin = TemplateInfo { id: "t1".into(), name: "Bulletin".into(), ..Default::default() };
        State {
            tokens: Some(Tokens { id_token: "i".into(), expires: i64::MAX, refresh_token: "r".into() }),
            me: Some(Me { parishes: vec![Parish { id: "p1".into(), name: "St Brigid's".into(), role: role.into() }], ..Default::default() }),
            templates: Some(BTreeMap::from([("p1".to_string(), vec![bulletin])])),
            ..Default::default()
        }
    }

    fn start_screen(st: State) -> Harness<'static, State> {
        let mut h = Harness::builder().with_size(egui::vec2(900.0, 700.0)).allow_missing_glyphs().build_ui_state(section, st);
        h.run();
        h
    }

    fn press(h: &mut Harness<'_, State>, label: &str) {
        h.get_by_label(label).click();
        h.run();
    }

    #[test]
    fn deleting_a_shared_template_asks_first() {
        let mut h = start_screen(parish("admin"));
        press(&mut h, "Delete");
        assert_eq!(h.state().wants, vec![], "nothing is deleted on the first click");
        assert!(h.query_by_label_contains("Delete “Bulletin” for everyone").is_some());
        press(&mut h, "Keep it");
        assert_eq!(h.state().wants, vec![]);
        assert!(h.query_by_label_contains("for everyone").is_none());
        press(&mut h, "Delete");
        press(&mut h, "Delete it");
        assert_eq!(h.state().wants, vec![Want::DeleteTemplate("t1".into())]);
        assert!(h.query_by_label_contains("for everyone").is_none());
    }

    /// The dialog, what it draws from, and what it asked to save.
    type Saving = (SaveDialog, State, Option<(String, String)>);

    fn save_screen(st: State, name: &str) -> Harness<'static, Saving> {
        let mut dialog = SaveDialog::default();
        dialog.open_for(name);
        let mut h = Harness::builder().with_size(egui::vec2(900.0, 700.0)).allow_missing_glyphs().build_ui_state(
            |ui, (dialog, st, out): &mut Saving| {
                if let Some(saved) = dialog.show_in(ui.ctx(), st) {
                    *out = Some(saved);
                }
            },
            (dialog, st, None),
        );
        h.run();
        h
    }

    #[test]
    fn the_save_dialog_says_when_it_will_replace_a_template() {
        let mut h = save_screen(parish("admin"), "Bulletin");
        assert!(h.state().1.wants.contains(&Want::LoadTemplates), "it asks for the list as it is now");
        assert!(h.query_by_label_contains("Saving will replace it").is_some());
        h.get_by_label("Replace it").click();
        h.run();
        assert_eq!(h.state().2, Some(("p1".into(), "Bulletin".into())));

        let h = save_screen(parish("admin"), "Flyer");
        assert!(h.query_by_label_contains("already").is_none());
        assert!(h.query_by_label("Save to the parish").is_some());
    }

    #[test]
    fn a_member_is_told_that_someone_elses_name_is_taken() {
        let mut h = save_screen(parish("member"), "Bulletin");
        assert!(h.query_by_label_contains("Someone else saved “Bulletin”").is_some());
        h.get_by_label("Replace it").click();
        h.run();
        assert_eq!(h.state().2, None);
    }

    #[test]
    fn with_two_parishes_none_is_picked_by_its_name() {
        let two = |last: &str| {
            let mut st = parish("admin");
            st.me.as_mut().unwrap().parishes.push(Parish { id: "p2".into(), name: "Zion".into(), role: "member".into() });
            st.last_parish = last.into();
            st
        };
        let mut h = save_screen(two(""), "Flyer");
        h.get_by_label("Save to the parish").click();
        h.run();
        assert_eq!(h.state().2, None, "nothing is saved until a parish is chosen");

        let mut h = save_screen(two("p2"), "Flyer");
        h.get_by_label("Save to the parish").click();
        h.run();
        assert_eq!(h.state().2, Some(("p2".into(), "Flyer".into())));
    }

    #[test]
    fn saving_waits_for_the_parishs_list() {
        let st = State { loading_templates: true, ..parish("admin") };
        let mut h = save_screen(st, "Flyer");
        h.get_by_label("Save to the parish").click();
        h.run();
        assert_eq!(h.state().2, None);
        assert!(h.query_by_label_contains("Checking the parish's templates").is_some());
    }
}
