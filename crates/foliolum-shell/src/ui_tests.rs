//! The ribbon, the page strip and the mode switch as someone uses them: frames are run, the text on
//! screen is read back, and clicks go where that text is.
use std::sync::{Mutex, MutexGuard};

use super::*;
use egui::{Event, Modifiers, PointerButton, Pos2, Rect, Shape, pos2};
use serde_json::json;

/// Holds the simple/full switch, which is one for the whole process, for one test; simple again after.
pub(crate) struct Mode(#[allow(dead_code)] MutexGuard<'static, ()>);

pub(crate) fn mode(simple: bool) -> Mode {
    static LOCK: Mutex<()> = Mutex::new(());
    let held = LOCK.lock().unwrap_or_else(|e| e.into_inner());
    set_simple(simple);
    Mode(held)
}

impl Drop for Mode {
    fn drop(&mut self) {
        set_simple(true);
    }
}

type Part = fn(&mut DesignApp, &mut egui::Ui);

/// A window showing one part of the shell.
struct Window {
    ctx: egui::Context,
    app: DesignApp,
    part: Part,
    /// The text drawn in the last frame, with where it is and its colour.
    texts: Vec<(String, Rect, Color32)>,
}

impl Window {
    fn new(app: DesignApp, part: Part) -> Window {
        let ctx = egui::Context::default();
        let mut fonts = egui::FontDefinitions::default();
        let body = fonts.families[&egui::FontFamily::Proportional].clone();
        fonts.families.insert(egui::FontFamily::Name("semibold".into()), body);
        ctx.set_fonts(fonts);
        let mut w = Window { ctx, app, part, texts: Vec::new() };
        // Fonts take effect, and sizes settle, from the second frame.
        w.frame(vec![]);
        w.frame(vec![]);
        w
    }

    fn frame(&mut self, events: Vec<Event>) {
        let screen = Rect::from_min_size(Pos2::ZERO, vec2(1600.0, 900.0));
        let input = egui::RawInput { screen_rect: Some(screen), events, ..Default::default() };
        let (app, part) = (&mut self.app, self.part);
        let mut out = self.ctx.run_ui(input, |ui| part(app, ui));
        out.textures_delta.clear();
        self.texts.clear();
        for s in &out.shapes {
            read(&s.shape, &mut self.texts);
        }
    }

    fn labels(&self) -> Vec<&str> {
        self.texts.iter().map(|(t, _, _)| t.as_str()).collect()
    }

    fn shows(&self, label: &str) -> bool {
        self.labels().contains(&label)
    }

    fn find(&self, label: &str) -> &(String, Rect, Color32) {
        self.texts.iter().find(|(t, _, _)| t == label).unwrap_or_else(|| panic!("{label:?} is not among {:?}", self.labels()))
    }

    fn click_at(&mut self, pos: Pos2) {
        let button = |pressed| Event::PointerButton { pos, button: PointerButton::Primary, pressed, modifiers: Modifiers::NONE };
        for e in [Event::PointerMoved(pos), button(true), button(false)] {
            self.frame(vec![e]);
        }
        // Away again, so no tooltip or hover is left over the next thing.
        self.frame(vec![Event::PointerMoved(pos2(1590.0, 890.0))]);
    }

    fn click(&mut self, label: &str) {
        self.click_at(self.find(label).1.center());
    }
}

/// The text in `shape`.
fn read(shape: &Shape, out: &mut Vec<(String, Rect, Color32)>) {
    match shape {
        Shape::Vec(v) => v.iter().for_each(|s| read(s, out)),
        Shape::Text(t) => {
            let color = t.galley.job.sections.first().map_or(t.fallback_color, |s| s.format.color);
            out.push((t.galley.text().to_string(), t.visual_bounding_rect(), color));
        }
        _ => {}
    }
}

fn empty() -> DesignApp {
    DesignApp::new(designcraft_engine::Session::new(), Default::default())
}

/// The app with a document of five facing pages open, and a canvas to show it on.
fn with_document() -> DesignApp {
    let mut app = empty();
    app.run("file.new", json!({"pages": 5, "facingPages": true})).unwrap();
    app
}

fn labels_of(tab: &tables::Tab) -> Vec<&'static str> {
    tab.groups.iter().flat_map(|g| g.buttons).map(|b| b.label).collect()
}

#[test]
fn the_ribbon_opens_on_home_and_each_tab_shows_its_own_buttons() {
    let _mode = mode(true);
    let mut w = Window::new(with_document(), ribbon);
    assert_eq!(TABS[tables::START_TAB].name, "Home");
    assert!(w.shows("Undo") && w.shows("Find and replace…"), "{:?}", w.labels());
    for tab in TABS {
        w.click(tab.name);
        for g in tab.groups {
            assert!(w.shows(g.caption), "{}: no caption {}", tab.name, g.caption);
        }
        let own = labels_of(tab);
        for l in &own {
            assert!(w.shows(l), "{}: no button {l}", tab.name);
        }
        for l in TABS.iter().filter(|t| t.name != tab.name).flat_map(labels_of).filter(|l| !own.contains(l)) {
            // A tab or caption may share a button's word (Page, Pages).
            let elsewhere = TABS.iter().any(|t| t.name == l) || tab.groups.iter().any(|g| g.caption == l);
            assert!(elsewhere || !w.shows(l), "{} still shows {l}", tab.name);
        }
    }
}

#[test]
fn a_ribbon_button_does_its_job_when_clicked() {
    let _mode = mode(true);
    let mut w = Window::new(with_document(), ribbon);
    w.click("Zoom");
    assert_eq!(w.app.session.tool_id(), "zoom");
    w.click("Insert");
    w.click("Text box");
    assert_eq!(w.app.session.tool_id(), "type");
    // A menu command that asks first opens its dialog and changes nothing yet.
    let pages = |w: &Window| w.app.session.active().unwrap().doc.page_count();
    w.click("Page");
    w.click("Add a page");
    assert_eq!(w.app.ui.dialog.as_ref().map(|d| d.id.as_str()), Some("insertPages"));
    assert_eq!(pages(&w), 5);
    w.app.ui.dialog = None;
    // One that does not ask acts at once.
    w.app.run("layout.pages.insert", json!({"count": 1})).unwrap();
    assert_eq!(pages(&w), 6);
    w.click("Home");
    w.click("Undo");
    assert_eq!(pages(&w), 5);
}

/// A greyed-out button looks it and does nothing.
#[test]
fn a_button_with_nothing_to_work_on_is_grey_and_dead() {
    let _mode = mode(true);
    let mut w = Window::new(empty(), ribbon);
    let t = Tokens::get(&w.ctx);
    assert_ne!(t.text, t.text_disabled, "the check would pass on nothing");
    assert_eq!(w.find("Undo").2, t.text_disabled);
    assert_eq!(w.find("Select").2, t.text, "tools need no document");
    w.click("Page");
    assert_eq!(w.find("Add a page").2, t.text_disabled);
    w.click("Add a page");
    assert!(w.app.session.active().is_none() && w.app.ui.dialog.is_none());
}

static ASKED: Mutex<Vec<String>> = Mutex::new(Vec::new());

/// The one test that sets the app's actions (they are set once for the whole process).
#[test]
fn the_apps_own_buttons_wake_up_when_the_app_takes_them() {
    let _mode = mode(true);
    let button = |id: &str| tables::buttons().find(|b| matches!(b.action, Action::App(a) if a == id)).unwrap();
    let (none, open) = (empty(), with_document());
    for id in ["sign", "account", "profile"] {
        assert!(!enabled(&open, button(id)), "{id} with nothing to run it");
    }
    assert!(set_app_actions(|_, id| ASKED.lock().unwrap().push(id.to_string())));
    assert!(!set_app_actions(|_, _| panic!("a second runner took over")), "set once");
    // Our details and the account need no document; the rest work on the open one.
    for (id, without_document) in [("account", true), ("profile", true), ("sign", false), ("smart", false), ("copyfit", false), ("proofread", false)]
    {
        assert_eq!(enabled(&none, button(id)), without_document, "{id} with no document");
        assert!(enabled(&open, button(id)), "{id} with a document");
    }
    let mut w = Window::new(open, ribbon);
    w.click("Proofread…");
    w.click("File");
    w.click("Your parish…");
    assert_eq!(*ASKED.lock().unwrap(), ["proofread", "account"]);
}

#[test]
fn the_full_editor_has_no_ribbon_or_page_strip_and_the_switch_goes_both_ways() {
    let _mode = mode(true);
    let mut switch = Window::new(with_document(), mode_switch);
    assert!(switch.shows("Full editor"));
    switch.click("Full editor");
    assert!(!simple());
    assert!(switch.shows("Simple editor"), "{:?}", switch.labels());
    for part in [ribbon as Part, page_strip] {
        let w = Window::new(with_document(), part);
        assert_eq!(w.labels(), Vec::<&str>::new());
    }
    switch.click("Simple editor");
    assert!(simple());
    assert!(!Window::new(with_document(), page_strip).labels().is_empty());
}

#[test]
fn the_page_strip_numbers_the_spreads_and_is_not_there_without_a_document() {
    let _mode = mode(true);
    assert_eq!(Window::new(empty(), page_strip).labels(), Vec::<&str>::new());
    assert_eq!(Window::new(with_document(), page_strip).labels(), ["1", "2–3", "4–5"]);
}

#[test]
fn clicking_a_page_in_the_strip_goes_there() {
    let _mode = mode(true);
    let mut app = with_document();
    app.canvas_rect = Some(Rect::from_min_size(pos2(200.0, 100.0), vec2(1000.0, 700.0)));
    let mut w = Window::new(app, page_strip);
    let page = |w: &Window| designcraft_ui_egui::canvas::current_page(&w.app);
    // Above a spread's number, either side of the spine: its left page and its right one.
    for (spread, dx, want) in [("4–5", 10.0, 4), ("2–3", -10.0, 1), ("4–5", -10.0, 3), ("1", 0.0, 0)] {
        let at = w.find(spread).1.center() + vec2(dx, -40.0);
        w.click_at(at);
        assert_eq!(page(&w), Some(want), "{spread} at {dx}");
    }
}
