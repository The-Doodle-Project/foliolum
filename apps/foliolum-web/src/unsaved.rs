//! Whether leaving the page would lose work: the shell asks the browser to confirm a close or reload
//! only while this is true.

use designcraft_engine::{DocState, Session};

/// Does any open document, active or not, have changes that have not been saved?
pub(crate) fn any(session: &Session) -> bool {
    session.documents().iter().any(DocState::is_dirty)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn run(session: &mut Session, command: &str, params: serde_json::Value) {
        session.execute(command, &params).unwrap();
    }

    #[test]
    fn nothing_open_or_nothing_changed_is_not_unsaved() {
        let mut session = Session::new();
        assert!(!any(&session));
        run(&mut session, "file.new", json!({}));
        assert!(!any(&session));
    }

    #[test]
    fn an_edit_is_unsaved_until_it_is_saved_or_undone() {
        let dir = std::env::temp_dir().join(format!("foliolum-unsaved-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut session = Session::new();
        run(&mut session, "file.new", json!({}));
        run(&mut session, "frame.create", json!({"rect": [36, 36, 300, 200]}));
        assert!(any(&session));
        run(&mut session, "edit.undo", json!({}));
        assert!(!any(&session));
        run(&mut session, "edit.redo", json!({}));
        run(&mut session, "file.saveAs", json!({"path": dir.join("saved.designcraft")}));
        assert!(!any(&session));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn a_change_in_a_document_behind_the_active_one_counts() {
        let mut session = Session::new();
        run(&mut session, "file.new", json!({}));
        run(&mut session, "frame.create", json!({"rect": [36, 36, 300, 200]}));
        run(&mut session, "file.new", json!({}));
        assert!(!session.doc().unwrap().is_dirty());
        assert!(any(&session));
    }
}
