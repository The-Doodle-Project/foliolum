//! Review > Proofread (#60): the selected text box's story goes to Foliolum's backend, which asks
//! the fleet's AI relay and sends back suggestions, each naming the words it would change by
//! character offsets into the text that was sent. Nothing changes until the person applies a
//! suggestion; each one applied is one undo step (`text.select` then `text.insert`). Before one is
//! applied its words are checked against the story as it is now, so editing the text while the
//! dialog is open can't make a fix land on the wrong words.
//!
//! A long story goes in parts ([`parts`]), one request each, one after another: the local model's
//! time grows with the text, and a request can't outlast Cloudflare's 100 s.
use designcraft_engine::Session;
use serde::Deserialize;
use serde_json::json;

#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
pub struct Suggestion {
    pub start: usize,
    pub end: usize,
    pub original: String,
    pub replacement: String,
    #[serde(default)]
    pub reason: String,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Mark {
    Open,
    Applied,
    Skipped,
}

/// One proofread story and what became of each suggestion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Proof {
    pub story: u64,
    /// The story's text as it was sent.
    pub sent: String,
    pub items: Vec<(Suggestion, Mark)>,
    /// Why some of the text went unchecked (a part that failed), or empty.
    pub note: String,
}

/// The most one check sends, in all its parts (the backend's own limit per request).
pub const MAX_TEXT: usize = 6000;

/// Characters a part aims to stay under. A paragraph longer than this is split at sentence ends,
/// or failing those at spaces.
pub const PART_CHARS: usize = 700;

/// `text` in parts of at most [`PART_CHARS`] characters (where the text allows), split at
/// paragraph ends, then sentence ends, then spaces, each with its character offset in `text`.
/// Parts with nothing but white space are left out.
pub fn parts(text: &str) -> Vec<(usize, String)> {
    let chars: Vec<char> = text.chars().collect();
    let mut out = Vec::new();
    let mut start = 0;
    while start < chars.len() {
        let mut end = chars.len();
        if end - start > PART_CHARS {
            let window = &chars[start..start + PART_CHARS];
            // The last break of the best kind inside the window, cut just after it.
            let after = |f: &dyn Fn(usize) -> bool| (1..window.len()).rev().find(|&i| f(i)).map(|i| start + i + 1);
            end = after(&|i| window[i] == '\n')
                .or_else(|| after(&|i| matches!(window[i - 1], '.' | '!' | '?') && window[i] == ' '))
                .or_else(|| after(&|i| window[i] == ' '))
                .unwrap_or(start + PART_CHARS);
        }
        let part: String = chars[start..end].iter().collect();
        if !part.trim().is_empty() {
            out.push((start, part));
        }
        start = end;
    }
    out
}

/// The byte offset of character `n` of `s` (the end when `n` is past it).
fn byte_at(s: &str, n: usize) -> usize {
    s.char_indices().nth(n).map_or(s.len(), |(i, _)| i)
}

/// The text to proofread: the story being typed in, or else the selected text box's.
pub fn selected_story(s: &Session) -> Option<(u64, String)> {
    let st = s.doc().ok()?;
    let story = match &st.selection.text {
        Some(t) => t.story,
        None => st.doc.item(crate::smart::selected_frame(s)?)?.text_frame()?.story,
    };
    Some((story.0, st.doc.stories.get(&story)?.text.clone()))
}

impl Proof {
    /// Suggestions from the backend, kept only where they name the words the sent text has there.
    pub fn new(story: u64, sent: String, suggestions: Vec<Suggestion>) -> Proof {
        let chars = sent.chars().count();
        let items = suggestions
            .into_iter()
            .filter(|x| {
                x.start < x.end && x.end <= chars && {
                    let (a, b) = (byte_at(&sent, x.start), byte_at(&sent, x.end));
                    sent[a..b] == x.original
                }
            })
            .map(|x| (x, Mark::Open))
            .collect();
        Proof { story, sent, items, note: String::new() }
    }

    /// Where suggestion `i` sits in the story now: its bytes in the sent text, moved by every fix
    /// already applied before it.
    fn range_now(&self, i: usize) -> (usize, usize) {
        let (x, _) = &self.items[i];
        let (a, b) = (byte_at(&self.sent, x.start), byte_at(&self.sent, x.end));
        let shift: isize =
            self.items[..i].iter().filter(|(_, m)| *m == Mark::Applied).map(|(y, _)| y.replacement.len() as isize - y.original.len() as isize).sum();
        ((a as isize + shift) as usize, (b as isize + shift) as usize)
    }

    /// Applies suggestion `i` to the story, as one undo step.
    pub fn apply(&mut self, s: &mut Session, i: usize) -> Result<(), String> {
        if self.items.get(i).is_none_or(|(_, m)| *m != Mark::Open) {
            return Ok(());
        }
        let (a, b) = self.range_now(i);
        let now = {
            let st = s.doc().map_err(|e| e.to_string())?;
            st.doc.stories.get(&designcraft_engine::doc::StoryId(self.story)).map(|t| t.text.clone()).ok_or("That text box is gone.")?
        };
        let (x, _) = &self.items[i];
        if now.get(a..b) != Some(x.original.as_str()) {
            return Err("The text has changed since it was proofread. Proofread it again.".into());
        }
        s.execute("text.select", &json!({"story": self.story, "anchor": a, "focus": b})).map_err(|e| e.to_string())?;
        s.execute("text.insert", &json!({"text": x.replacement, "raw": true})).map_err(|e| e.to_string())?;
        self.items[i].1 = Mark::Applied;
        Ok(())
    }

    pub fn open(&self) -> usize {
        self.items.iter().filter(|(_, m)| *m == Mark::Open).count()
    }
}

/// What to say under a finished check: parts left unchecked (those checked, the parts in all, and
/// why the next one failed), and whether there were more suggestions than are shown.
pub fn note(unchecked: Option<(usize, usize, &str)>, more: bool) -> String {
    let mut said = Vec::new();
    if let Some((done, total, why)) = unchecked {
        said.push(format!("Checked {done} of {total} parts; the rest wasn't checked. {why}"));
    }
    if more {
        said.push("There were more suggestions than can be shown at once. Apply these, then proofread again.".into());
    }
    said.join(" ")
}

/// What the proofread dialog asks of the shell.
pub enum Want {
    /// Send the selected text box's text.
    Check(u64, String),
}

/// Seconds the dialog waits for each part's answer before it stops and says so. The server gives
/// up on the proofreader sooner (175 s), so this only fires when an answer never arrives.
pub const WAIT: f64 = 200.0;

/// Review > Proofread's dialog.
#[derive(Default)]
pub struct Dialog {
    pub open: bool,
    pub busy: bool,
    /// App time the part in progress was sent.
    pub sent: f64,
    /// Parts answered and parts in all, for the check in progress (written by the requests).
    pub progress: std::sync::Arc<(std::sync::atomic::AtomicUsize, std::sync::atomic::AtomicUsize)>,
    /// Parts answered when the dialog last looked.
    seen: usize,
    pub message: String,
    pub proof: Option<Proof>,
}

impl Dialog {
    /// Gives up on a check that has waited longer than [`WAIT`] at app time `now`. A late answer
    /// is still shown if it comes.
    pub fn expire(&mut self, now: f64) {
        let done = self.progress.0.load(std::sync::atomic::Ordering::Relaxed);
        if done != self.seen {
            // Each part gets its own wait.
            self.seen = done;
            self.sent = now;
        }
        if self.busy && now - self.sent > WAIT {
            self.busy = false;
            self.message = "The proofreader didn't answer. Try again in a minute.".into();
        }
    }

    pub fn show(&mut self, ctx: &egui::Context, s: &mut Session) -> Option<Want> {
        if !self.open {
            return None;
        }
        let mut open = true;
        let mut want = None;
        egui::Window::new("Proofread").open(&mut open).collapsible(false).resizable(true).default_width(480.0).pivot(egui::Align2::CENTER_TOP).default_pos(ctx.content_rect().center_top() + egui::vec2(0.0, 140.0)).show(ctx, |ui| {
            ui.label("Checks the selected text box, or the one you are typing in, for spelling, grammar and punctuation. Nothing changes until you apply a suggestion, and Undo takes back each one.");
            ui.add_space(4.0);
            if self.busy {
                ui.horizontal(|ui| {
                    ui.spinner();
                    let (done, total) = (
                        self.progress.0.load(std::sync::atomic::Ordering::Relaxed),
                        self.progress.1.load(std::sync::atomic::Ordering::Relaxed),
                    );
                    if total > 1 {
                        ui.label(format!("Proofreading part {} of {total}… each can take a minute or two.", (done + 1).min(total)));
                    } else {
                        ui.label("Proofreading… this can take a minute or two.");
                    }
                });
            } else if ui.button(if self.proof.is_some() { "Proofread again" } else { "Proofread the selected text box" }).clicked() {
                match selected_story(s) {
                    Some((_, text)) if text.trim().is_empty() => self.message = "That text box is empty.".into(),
                    Some((_, text)) if text.chars().count() > MAX_TEXT => {
                        self.message = "That's more than 6,000 characters: proofread a shorter story, or split it across text boxes.".into()
                    }
                    Some((story, text)) => {
                        self.message.clear();
                        want = Some(Want::Check(story, text));
                    }
                    None => self.message = "Select one text box first.".into(),
                }
            }
            if let Some(proof) = &mut self.proof {
                ui.separator();
                if proof.items.is_empty() && proof.note.is_empty() {
                    ui.label("No suggestions: it reads well.");
                }
                if !proof.note.is_empty() {
                    ui.label(egui::RichText::new(&proof.note).small());
                }
                let mut apply = None;
                egui::ScrollArea::vertical().max_height(320.0).show(ui, |ui| {
                    for (i, (x, mark)) in proof.items.iter_mut().enumerate() {
                        ui.horizontal_wrapped(|ui| {
                            ui.label(egui::RichText::new(&x.original).strikethrough());
                            ui.label("→");
                            ui.label(egui::RichText::new(&x.replacement).strong());
                            if !x.reason.is_empty() {
                                ui.label(egui::RichText::new(&x.reason).small());
                            }
                            match mark {
                                Mark::Open => {
                                    if ui.small_button("Apply").clicked() {
                                        apply = Some(i);
                                    }
                                    if ui.small_button("Skip").clicked() {
                                        *mark = Mark::Skipped;
                                    }
                                }
                                Mark::Applied => {
                                    ui.label(egui::RichText::new("applied").small().italics());
                                }
                                Mark::Skipped => {
                                    ui.label(egui::RichText::new("skipped").small().italics());
                                }
                            }
                        });
                    }
                });
                if proof.open() > 1 && ui.button("Apply all").clicked() {
                    for i in 0..proof.items.len() {
                        if let Err(e) = proof.apply(s, i) {
                            self.message = e;
                            break;
                        }
                    }
                }
                if let Some(i) = apply
                    && let Err(e) = proof.apply(s, i)
                {
                    self.message = e;
                }
            }
            if !self.message.is_empty() {
                ui.label(egui::RichText::new(&self.message).small());
            }
        });
        self.open = open;
        want
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use designcraft_engine::doc::ItemId;

    fn session(text: &str) -> (Session, u64) {
        let mut s = Session::new();
        s.execute("file.new", &json!({})).unwrap_or_default();
        let r = s.execute("frame.create", &json!({"rect": [36, 36, 400, 300], "content": "text", "text": text})).unwrap_or_default();
        let id = ItemId(r["id"].as_u64().unwrap_or_default());
        let story = s.doc().ok().and_then(|d| d.doc.item(id)?.text_frame().map(|f| f.story.0)).unwrap_or_default();
        let _ = s.execute("selection.set", &json!({"ids": [id.0]}));
        (s, story)
    }

    fn text(s: &Session, story: u64) -> String {
        s.doc().ok().and_then(|d| d.doc.stories.get(&designcraft_engine::doc::StoryId(story)).map(|t| t.text.clone())).unwrap_or_default()
    }

    fn sug(start: usize, end: usize, original: &str, replacement: &str) -> Suggestion {
        Suggestion { start, end, original: original.into(), replacement: replacement.into(), reason: String::new() }
    }

    #[test]
    fn suggestions_apply_in_any_order_even_after_accented_text() {
        // "Café" puts a 2-byte character before the fixes, so characters and bytes differ.
        let sent = "Café opens Sunay. Teh coffee is \"free\".";
        let (mut s, story) = session(sent);
        let (got, sent) = selected_story(&s).unwrap();
        assert_eq!(got, story);
        let mut p = Proof::new(story, sent.clone(), vec![sug(11, 16, "Sunay", "Sunday"), sug(18, 21, "Teh", "The"), sug(0, 4, "Nope", "x")]);
        assert_eq!(p.items.len(), 2, "a suggestion whose words aren't there is dropped");
        p.apply(&mut s, 1).unwrap();
        p.apply(&mut s, 0).unwrap();
        assert_eq!(text(&s, story), "Café opens Sunday. The coffee is \"free\".", "inserted raw: the straight quotes stay");
        assert_eq!(p.open(), 0);
        // Each was its own undo step.
        s.execute("edit.undo", &json!({})).unwrap_or_default();
        assert_eq!(text(&s, story), "Café opens Sunay. The coffee is \"free\".");
    }

    #[test]
    fn long_text_goes_in_parts_that_cover_it() {
        assert!(parts("").is_empty());
        assert!(parts("  \n ").is_empty());
        assert_eq!(parts("Short."), vec![(0, "Short.".to_string())]);
        // Paragraphs: the cut falls after the last paragraph end that fits.
        let para = format!("{}.\n", "word ".repeat(60).trim_end());
        let text = para.repeat(6);
        let ps = parts(&text);
        assert!(ps.len() > 1);
        for (start, part) in &ps {
            assert!(part.chars().count() <= PART_CHARS);
            assert!(part.ends_with('\n'), "{part:?}");
            let got: String = text.chars().skip(*start).take(part.chars().count()).collect();
            assert_eq!(&got, part);
        }
        assert_eq!(ps.iter().map(|(_, p)| p.as_str()).collect::<String>(), text);
        // One long paragraph: sentence ends, then spaces.
        let one = "Join us on Sunday. ".repeat(80);
        let ps = parts(&one);
        assert!(ps.iter().all(|(_, p)| p.chars().count() <= PART_CHARS && p.ends_with(". ")));
        let words = "é".repeat(5) + &" ééééé".repeat(300);
        let ps = parts(&words);
        assert!(ps.iter().all(|(_, p)| p.chars().count() <= PART_CHARS));
        assert_eq!(ps.iter().map(|(_, p)| p.as_str()).collect::<String>(), words);
        // No break at all: cut at the limit.
        let solid = "x".repeat(PART_CHARS * 2 + 5);
        assert_eq!(parts(&solid).iter().map(|(s, _)| *s).collect::<Vec<_>>(), vec![0, PART_CHARS, PART_CHARS * 2]);
    }

    #[test]
    fn the_note_says_what_was_not_checked_and_what_was_left_out() {
        assert_eq!(note(None, false), "");
        assert!(note(None, true).contains("more suggestions"));
        let failed = note(Some((1, 3, "No answer.")), false);
        assert_eq!(failed, "Checked 1 of 3 parts; the rest wasn't checked. No answer.");
        let both = note(Some((1, 3, "No answer.")), true);
        assert!(both.starts_with(&failed) && both.contains("more suggestions"), "{both}");
    }

    #[test]
    fn a_new_part_gets_its_own_wait() {
        let mut d = Dialog { busy: true, sent: 0.0, ..Default::default() };
        d.expire(WAIT - 1.0);
        d.progress.0.store(1, std::sync::atomic::Ordering::Relaxed);
        d.expire(WAIT + 5.0);
        assert!(d.busy, "the second part started at {}", WAIT + 5.0);
        d.expire(2.0 * WAIT + 6.0);
        assert!(!d.busy);
    }

    #[test]
    fn a_check_that_never_answers_stops_waiting() {
        let mut d = Dialog { busy: true, sent: 10.0, ..Default::default() };
        d.expire(10.0 + WAIT - 1.0);
        assert!(d.busy && d.message.is_empty());
        d.expire(10.0 + WAIT + 1.0);
        assert!(!d.busy);
        assert!(d.message.contains("didn't answer"));
    }

    #[test]
    fn the_story_being_typed_in_counts_as_selected() {
        let (mut s, story) = session("Join us Sunay.");
        let _ = s.execute("selection.set", &json!({"ids": []}));
        assert_eq!(selected_story(&s), None);
        let _ = s.execute("text.select", &json!({"story": story, "anchor": 3, "focus": 3}));
        assert_eq!(selected_story(&s), Some((story, "Join us Sunay.".to_string())));
    }

    #[test]
    fn a_fix_whose_words_were_edited_since_is_refused() {
        let (mut s, story) = session("Join us Sunay.");
        let (_, sent) = selected_story(&s).unwrap();
        let mut p = Proof::new(story, sent, vec![sug(8, 13, "Sunay", "Sunday")]);
        let _ = s.execute("text.select", &json!({"story": story, "anchor": 8, "focus": 13}));
        let _ = s.execute("text.insert", &json!({"text": "Monday", "raw": true}));
        assert!(p.apply(&mut s, 0).unwrap_err().contains("changed"));
        assert_eq!(text(&s, story), "Join us Monday.");
    }
}
