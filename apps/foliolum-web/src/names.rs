//! How a signed-in person is named on screen (#92). The name Claviger sends can be the email itself
//! (the backend falls back to it when the account has no name), so a name that looks like an email
//! is never shown as a name. The email appears in one place only: the account dialog's header.
use crate::sign::looks_like_email;

/// The name to show for someone, or None when there is none worth showing (empty, or an email).
pub fn shown(name: &str) -> Option<&str> {
    let n = name.trim();
    (!n.is_empty() && !looks_like_email(n)).then_some(n)
}

/// "Signed in as Ann." or, with no name to show, "Signed in."
pub fn signed_in_line(name: &str) -> String {
    shown(name).map_or_else(|| "Signed in.".to_string(), |n| format!("Signed in as {n}."))
}

/// The hover on a shared template: who saved it last, or nothing when that is only an email.
pub fn saved_by_line(name: &str) -> String {
    shown(name).map_or_else(String::new, |n| format!("Saved by {n}"))
}

/// The account dialog's first row: who is signed in (the one place the email is shown) and Sign out.
/// True when Sign out was pressed.
pub fn account_header(ui: &mut egui::Ui, name: &str, email: &str) -> bool {
    ui.horizontal(|ui| {
        ui.label(signed_in_line(name));
        if !email.is_empty() {
            ui.label(egui::RichText::new(email).small());
        }
        ui.small_button("Sign out").clicked()
    })
    .inner
}

#[cfg(test)]
mod tests {
    use super::*;
    use egui_kittest::kittest::Queryable as _;

    #[test]
    fn an_email_is_never_shown_as_a_name() {
        assert_eq!(shown("Ann Byrne"), Some("Ann Byrne"));
        assert_eq!(shown("  Ann "), Some("Ann"));
        assert_eq!(shown(""), None);
        assert_eq!(shown("ann@example.org"), None);
        assert_eq!(signed_in_line("Ann"), "Signed in as Ann.");
        assert_eq!(signed_in_line("ann@example.org"), "Signed in.");
        assert_eq!(signed_in_line(""), "Signed in.");
        assert_eq!(saved_by_line("Ann"), "Saved by Ann");
        assert_eq!(saved_by_line("ann@example.org"), "");
        assert_eq!(saved_by_line(""), "");
    }

    /// How many labels on the account header contain an "@".
    fn labels_with_at(name: &str, email: &str) -> usize {
        let mut h = egui_kittest::Harness::builder().build_ui(|ui| {
            account_header(ui, name, email);
        });
        h.run();
        h.query_all_by_label_contains("@").count()
    }

    #[test]
    fn only_the_account_header_prints_the_email_and_never_as_the_name() {
        // A named person: the line names them, the email sits beside it, once.
        assert_eq!(labels_with_at("Ann", "ann@example.org"), 1);
        // No name (the name is the email): the line is neutral, so the email is still shown only once.
        assert_eq!(labels_with_at("ann@example.org", "ann@example.org"), 1);
        // Nothing with an "@" at all when there is no email to show.
        assert_eq!(labels_with_at("ann@example.org", ""), 0);
    }
}
