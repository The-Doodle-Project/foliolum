//! The account window: signing in or up, and your parishes.
use super::{MIN_PASSWORD, State, Want, check_sign_up, people, state};

/// The account dialog's own fields (what is being typed).
#[derive(Default)]
pub struct Dialog {
    pub(super) creating: bool,
    pub(super) email: String,
    pub(super) password: String,
    pub(super) again: String,
    pub(super) parish: String,
    pub(super) local: String,
}

pub(super) fn field(ui: &mut egui::Ui, label: &str, text: &mut String, password: bool) {
    ui.horizontal(|ui| {
        let l = ui.add_sized([130.0, 20.0], egui::Label::new(label));
        ui.add(egui::TextEdit::singleline(text).password(password).desired_width(240.0).min_size(egui::vec2(240.0, 0.0))).labelled_by(l.id);
    });
}

impl Dialog {
    /// Draws "Your account and parish" while [`State::open`].
    pub fn show(&mut self, ctx: &egui::Context) {
        let mut st = state();
        if !st.open {
            return;
        }
        let mut open = true;
        let at = ctx.content_rect().center_top() + egui::vec2(0.0, 140.0);
        egui::Window::new("Your account and parish")
            .open(&mut open)
            .collapsible(false)
            .resizable(false)
            .default_width(440.0)
            .pivot(egui::Align2::CENTER_TOP)
            .default_pos(at)
            .show(ctx, |ui| {
                if st.signed_in() {
                    self.signed_in(ui, &mut st);
                } else {
                    self.signed_out(ui, &mut st);
                }
                if let Some(b) = &st.busy {
                    ui.horizontal(|ui| {
                        ui.spinner();
                        ui.label(b.as_str());
                    });
                }
                for m in [&st.message, &self.local] {
                    if !m.is_empty() {
                        ui.label(egui::RichText::new(m.as_str()).small());
                    }
                }
            });
        st.open = open;
    }

    fn signed_out(&mut self, ui: &mut egui::Ui, st: &mut State) {
        ui.label("Sign in to share templates with your parish and to proofread with AI. Foliolum works without an account too.");
        if st.invite.is_some() {
            ui.label(egui::RichText::new("You've been invited to a parish. Sign in or create an account to join it.").strong());
        }
        ui.add_space(6.0);
        if let Some(id) = st.waiting {
            ui.horizontal(|ui| {
                ui.spinner();
                ui.label("Finish signing in in the Claviger window…");
                if ui.small_button("Cancel").clicked() && st.waiting == Some(id) {
                    st.waiting = None;
                }
            });
            return;
        }
        ui.horizontal(|ui| {
            ui.selectable_value(&mut self.creating, false, "I have an account");
            ui.selectable_value(&mut self.creating, true, "Create an account");
        });
        ui.separator();
        if !self.creating {
            if ui.button("Sign in with Claviger").clicked() {
                st.message.clear();
                st.want(Want::SignIn);
            }
            ui.label(egui::RichText::new("Opens Claviger, our sign-in service, in a small window.").small());
            return;
        }
        field(ui, "Email", &mut self.email, false);
        field(ui, "Password", &mut self.password, true);
        field(ui, "Password again", &mut self.again, true);
        ui.label(
            egui::RichText::new(format!(
                "At least {MIN_PASSWORD} characters. After the account is made, Claviger asks for this password once more to sign you in."
            ))
            .small(),
        );
        if ui.add_enabled(st.busy.is_none(), egui::Button::new("Create account")).clicked() {
            match check_sign_up(&self.email, &self.password, &self.again) {
                Ok(()) => {
                    self.local.clear();
                    st.message.clear();
                    st.want(Want::SignUp { email: self.email.trim().to_string(), password: std::mem::take(&mut self.password) });
                    self.again.clear();
                }
                Err(why) => self.local = why,
            }
        }
    }

    fn signed_in(&mut self, ui: &mut egui::Ui, st: &mut State) {
        let (name, email) = st.me.as_ref().map(|m| (m.name.clone(), m.email.clone())).unwrap_or_default();
        if crate::names::account_header(ui, &name, &email) {
            st.want(Want::SignOut);
        }
        ui.separator();
        if st.me.is_none() {
            retry_loading(ui, st);
            return;
        }
        people::join_prompt(ui, st);
        let parishes = st.parishes().to_vec();
        if parishes.is_empty() {
            ui.label("You're not in a parish yet. Start one for your parish office, or ask its admin for an invite link.");
        }
        for p in &parishes {
            ui.horizontal(|ui| {
                ui.label(egui::RichText::new(&p.name).strong());
                ui.label(egui::RichText::new(if p.is_admin() { "admin" } else { "member" }).small());
                if p.is_admin() && ui.small_button("Invite people").clicked() {
                    st.want(Want::Invite(p.id.clone()));
                }
                if ui.small_button("Leave").clicked() {
                    st.want(Want::Leave(p.id.clone()));
                }
            });
            people::manage(ui, st, p);
            if let Some(link) = st.links.get(&p.id).cloned() {
                ui.horizontal(|ui| {
                    let mut shown = link.clone();
                    ui.add(egui::TextEdit::singleline(&mut shown).desired_width(300.0).min_size(egui::vec2(300.0, 0.0)))
                        .widget_info(|| egui::WidgetInfo::labeled(egui::accesskit::Role::TextInput, true, "Invite link"));
                    if ui.small_button("Copy").clicked() {
                        ui.ctx().copy_text(link.clone());
                    }
                });
                ui.label(egui::RichText::new("Send this link to the people who should join. It works for 14 days, for up to 25 people.").small());
            }
        }
        ui.add_space(6.0);
        ui.horizontal(|ui| {
            let l = ui.label("Start a parish");
            ui.add(
                egui::TextEdit::singleline(&mut self.parish)
                    .hint_text("St Brigid's, Riverside")
                    .desired_width(220.0)
                    .min_size(egui::vec2(220.0, 0.0)),
            )
            .labelled_by(l.id);
            if ui.add_enabled(!self.parish.trim().is_empty() && st.busy.is_none(), egui::Button::new("Start")).clicked() {
                st.want(Want::CreateParish(std::mem::take(&mut self.parish).trim().to_string()));
            }
        });
    }
}

/// Signed in, but who this is hasn't arrived (yet, or because the server couldn't be reached).
pub(super) fn retry_loading(ui: &mut egui::Ui, st: &mut State) {
    ui.label(egui::RichText::new("Your parish isn't loaded yet.").small());
    if ui.small_button("Try again").clicked() {
        st.message.clear();
        st.want(Want::LoadMe);
    }
}
