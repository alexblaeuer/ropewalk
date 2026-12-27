//! Sending the same lines to many sessions: who gets them, what exactly is
//! sent, and what was sent before.
//!
//! The text may contain secrets. It is never logged, is wiped when dropped,
//! and the types that hold it have no `Debug`.

use zeroize::Zeroizing;

use crate::layout::PaneId;

/// Sending to more sessions than this needs a confirmation.
const SEND_WITHOUT_ASKING: usize = 5;
const HISTORY_LENGTH: usize = 100;

/// Which panes the user wants to reach.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Choice {
    /// The active pane of the tab that is shown.
    #[default]
    Active,
    /// All panes in the tab that is shown.
    Tab,
    All,
}

/// A pane as far as sending is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub pane: PaneId,
    pub name: String,
    /// It is in the tab that is shown.
    pub in_tab: bool,
    /// It is the active one of its tab. Each tab has one.
    pub active: bool,
    pub connected: bool,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Target {
    pub pane: PaneId,
    pub name: String,
}

/// The panes that were asked for.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Targets {
    pub receiving: Vec<Target>,
    /// Not connected, so they get nothing.
    pub skipped: Vec<Target>,
}

impl Choice {
    pub fn pick(self, panes: &[Candidate]) -> Targets {
        let mut targets = Targets::default();
        for candidate in panes {
            let wanted = match self {
                Self::Active => candidate.in_tab && candidate.active,
                Self::Tab => candidate.in_tab,
                Self::All => true,
            };
            if !wanted {
                continue;
            }
            let target = Target {
                pane: candidate.pane,
                name: candidate.name.clone(),
            };
            if candidate.connected {
                targets.receiving.push(target);
            } else {
                targets.skipped.push(target);
            }
        }
        targets
    }
}

impl Targets {
    pub fn receives(&self, pane: PaneId) -> bool {
        self.receiving.iter().any(|target| target.pane == pane)
    }

    pub fn needs_confirmation(&self) -> bool {
        self.receiving.len() > SEND_WITHOUT_ASKING
    }
}

/// Lines ready to be sent.
#[derive(Clone)]
pub struct Lines(Zeroizing<String>);

impl Lines {
    /// Everything in the text, without control characters other than tabs.
    pub fn new(text: &str) -> Self {
        // Room for everything, so that no copy is left behind by growing.
        let mut clean = Zeroizing::new(String::with_capacity(text.len()));
        let mut characters = text.chars().peekable();
        while let Some(c) = characters.next() {
            match c {
                '\r' => {
                    characters.next_if_eq(&'\n');
                    clean.push('\n');
                }
                // These also look like line breaks in a text box.
                '\n' | '\u{2028}' | '\u{2029}' => clean.push('\n'),
                '\t' => clean.push(c),
                _ if c.is_control() => {}
                _ => clean.push(c),
            }
        }
        Self(clean)
    }

    /// Blank lines and nothing else.
    fn only_enter(&self) -> bool {
        self.0.bytes().all(|b| b == b'\n')
    }

    pub fn text(&self) -> &str {
        &self.0
    }

    /// An empty text is one blank line.
    pub fn count(&self) -> usize {
        self.0.split('\n').count()
    }

    /// Each line followed by Enter. In one piece, so that a session gets
    /// either everything or nothing.
    pub fn bytes(&self) -> Vec<u8> {
        let mut bytes = Vec::with_capacity(self.0.len() + 1);
        bytes.extend(self.0.bytes().map(|b| if b == b'\n' { b'\r' } else { b }));
        bytes.push(b'\r');
        bytes
    }
}

/// What goes to the sessions at once.
#[derive(Clone)]
pub enum Message {
    Lines(Lines),
    /// Without Enter, for example for the next page of a long output.
    Space,
}

impl Message {
    pub fn bytes(&self) -> Vec<u8> {
        match self {
            Self::Lines(lines) => lines.bytes(),
            Self::Space => vec![b' '],
        }
    }
}

/// What the Send button will do.
pub fn button_text(lines: &Lines, sessions: usize) -> String {
    let sessions = match sessions {
        1 => "1 session".to_owned(),
        count => format!("{count} sessions"),
    };
    match lines.count() {
        1 if lines.only_enter() => format!("Send Enter to {sessions}"),
        1 => format!("Send 1 line to {sessions}"),
        count => format!("Send {count} lines to {sessions}"),
    }
}

/// What is asked before a text is pasted. Line breaks at the end do not count
/// as lines, but they matter: the server may run what is before them.
pub fn paste_question(text: &str) -> String {
    let is_break = ['\n', '\r'];
    let content = text.trim_end_matches(is_break);
    let breaks = content.matches(is_break).count() - content.matches("\r\n").count();
    match breaks {
        _ if text.is_empty() => "No text to paste".to_owned(),
        0 if text.contains(is_break) => "Paste text with a line break?".to_owned(),
        0 => "Paste 1 line?".to_owned(),
        breaks => format!("Paste {} lines?", breaks + 1),
    }
}

/// What the Send button has done.
pub fn report(sent: usize, skipped: &[String]) -> String {
    let all = sent + skipped.len();
    if skipped.is_empty() {
        return format!("Sent to {sent} of {all}.");
    }
    format!("Sent to {sent} of {all}. Skipped: {}.", skipped.join(", "))
}

/// Earlier commands, in memory only.
#[derive(Default)]
pub struct History {
    sent: Vec<Lines>,
    /// The entry that is shown, and what was in the box before.
    shown: Option<(usize, Zeroizing<String>)>,
}

impl History {
    pub fn add(&mut self, lines: Lines) {
        self.shown = None;
        // Nothing worth bringing back.
        if lines.only_enter() {
            return;
        }
        if self.sent.last().is_some_and(|last| last.0 == lines.0) {
            return;
        }
        if self.sent.len() == HISTORY_LENGTH {
            self.sent.remove(0);
        }
        self.sent.push(lines);
    }

    /// The command before the one that is shown. `current` is the text in the
    /// box, which comes back at the end of [`Self::newer`].
    pub fn older(&mut self, current: &str) -> Option<&str> {
        let (index, draft) = match self.shown.take() {
            Some((index, draft)) => (index.saturating_sub(1), draft),
            None => (
                self.sent.len().checked_sub(1)?,
                Zeroizing::new(current.to_owned()),
            ),
        };
        self.shown = Some((index, draft));
        self.sent.get(index).map(Lines::text)
    }

    /// The command after the one that is shown.
    pub fn newer(&mut self) -> Option<Zeroizing<String>> {
        let (index, draft) = self.shown.take()?;
        match self.sent.get(index + 1) {
            Some(lines) => {
                let text = lines.0.clone();
                self.shown = Some((index + 1, draft));
                Some(text)
            }
            None => Some(draft),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Two tabs, whose first panes are the active ones.
    fn candidates() -> Vec<Candidate> {
        [
            (1, "web-01", true, true),
            (2, "web-02", true, false),
            (3, "db-01", false, true),
            (4, "db-02", false, false),
        ]
        .map(|(pane, name, in_tab, connected)| Candidate {
            pane,
            name: name.into(),
            in_tab,
            active: pane % 2 == 1,
            connected,
        })
        .into()
    }

    fn picked(choice: Choice) -> (Vec<PaneId>, Vec<PaneId>) {
        let targets = choice.pick(&candidates());
        let ids = |targets: &[Target]| targets.iter().map(|t| t.pane).collect();
        (ids(&targets.receiving), ids(&targets.skipped))
    }

    #[test]
    fn picks_the_targets() {
        assert_eq!(picked(Choice::Tab), (vec![1], vec![2]));
        assert_eq!(picked(Choice::All), (vec![1, 3], vec![2, 4]));
        let targets = Choice::All.pick(&candidates());
        assert!(targets.receives(3) && !targets.receives(4));
    }

    #[test]
    fn by_default_only_the_active_session_is_a_target() {
        assert_eq!(picked(Choice::default()), (vec![1], vec![]));
        let mut panes = candidates();
        let mut pick = |change: fn(&mut Candidate)| {
            panes.iter_mut().for_each(change);
            let targets = Choice::Active.pick(&panes);
            let ids = |targets: Vec<Target>| targets.iter().map(|t| t.pane).collect::<Vec<_>>();
            (ids(targets.receiving), ids(targets.skipped))
        };
        // Another tab, then another pane, which is not connected.
        assert_eq!(pick(|pane| pane.in_tab = !pane.in_tab), (vec![3], vec![]));
        assert_eq!(pick(|pane| pane.active = !pane.active), (vec![], vec![4]));
        assert_eq!(pick(|pane| pane.in_tab = false), (vec![], vec![]));
    }

    #[test]
    fn asks_above_five_connected_sessions() {
        let targets = |connected: u64| {
            let panes: Vec<_> = (0..20)
                .map(|pane| Candidate {
                    pane,
                    name: String::new(),
                    in_tab: true,
                    active: pane == 0,
                    connected: pane < connected,
                })
                .collect();
            Choice::Tab.pick(&panes)
        };
        assert!(!targets(5).needs_confirmation());
        assert!(targets(6).needs_confirmation());
    }

    fn sent(text: &str) -> (usize, String) {
        let lines = Lines::new(text);
        (lines.count(), String::from_utf8(lines.bytes()).unwrap())
    }

    #[test]
    fn sends_lines_in_order() {
        assert_eq!(sent("uptime"), (1, "uptime\r".into()));
        assert_eq!(sent("a\nb\nc"), (3, "a\rb\rc\r".into()));
        assert_eq!(sent("a\r\nb\rc\u{2029}d"), (4, "a\rb\rc\rd\r".into()));
    }

    #[test]
    fn sends_blank_lines_as_they_are() {
        assert_eq!(sent("a\n"), (2, "a\r\r".into()));
        assert_eq!(sent("a\n\n"), (3, "a\r\r\r".into()));
        assert_eq!(sent("\na"), (2, "\ra\r".into()));
        assert_eq!(
            sent("\n  a \n\n b  \n\n  \n"),
            (7, "\r  a \r\r b  \r\r  \r\r".into())
        );
        assert_eq!(sent("  "), (1, "  \r".into()));
        assert_eq!(sent(""), (1, "\r".into()));
        assert_eq!(sent("\n"), (2, "\r\r".into()));
        assert_eq!(sent("\r\n\n"), (3, "\r\r\r".into()));
    }

    #[test]
    fn sends_a_space_without_enter() {
        assert_eq!(Message::Space.bytes(), b" ");
        assert_eq!(Message::Lines(Lines::new("a")).bytes(), b"a\r");
    }

    #[test]
    fn removes_control_characters() {
        assert_eq!(
            sent("a\x1b[201~\x03b\tc\u{9b}é"),
            (1, "a[201~b\tcé\r".into())
        );
    }

    #[test]
    fn says_what_happens() {
        let button = |text, sessions| button_text(&Lines::new(text), sessions);
        assert_eq!(button("a\nb\nc", 4), "Send 3 lines to 4 sessions");
        assert_eq!(button("a\n", 4), "Send 2 lines to 4 sessions");
        assert_eq!(button("a", 1), "Send 1 line to 1 session");
        assert_eq!(button("a", 0), "Send 1 line to 0 sessions");
        assert_eq!(button("", 2), "Send Enter to 2 sessions");
        assert_eq!(button("\n", 2), "Send 2 lines to 2 sessions");
        assert_eq!(report(3, &[]), "Sent to 3 of 3.");
        assert_eq!(
            report(7, &["db-02".into()]),
            "Sent to 7 of 8. Skipped: db-02."
        );
    }

    #[test]
    fn asks_before_pasting() {
        assert_eq!(paste_question("a\nb\nc"), "Paste 3 lines?");
        assert_eq!(paste_question("a\r\n\r\nb\rc\r\n"), "Paste 4 lines?");
        assert_eq!(paste_question("a\n"), "Paste text with a line break?");
        assert_eq!(paste_question("\n\n"), "Paste text with a line break?");
        assert_eq!(paste_question("a"), "Paste 1 line?");
        assert_eq!(paste_question(""), "No text to paste");
    }

    #[test]
    fn brings_back_earlier_commands() {
        let mut history = History::default();
        assert!(history.older("draft").is_none());
        assert!(history.newer().is_none());
        // Enter alone is not kept.
        for text in ["", "one", "two", "two", "\n\n"] {
            history.add(Lines::new(text));
        }
        assert_eq!(history.older("draft"), Some("two"));
        assert_eq!(history.older("two"), Some("one"));
        assert_eq!(history.older("one"), Some("one"));
        assert_eq!(history.newer().unwrap().as_str(), "two");
        assert_eq!(history.newer().unwrap().as_str(), "draft");
        assert!(history.newer().is_none());
        for number in 0..=HISTORY_LENGTH {
            history.add(Lines::new(&number.to_string()));
        }
        assert_eq!(history.sent.len(), HISTORY_LENGTH);
    }
}
