//! Sending the same lines to many sessions: who gets them, what exactly is
//! sent, and what was sent before.
//!
//! The text may contain secrets. It is never logged, is wiped when dropped,
//! and the types that hold it have no `Debug`.

use std::collections::BTreeSet;

use zeroize::Zeroizing;

use crate::layout::PaneId;

/// Sending to more sessions than this needs a confirmation.
const SEND_WITHOUT_ASKING: usize = 5;
const HISTORY_LENGTH: usize = 100;

/// Which panes the user wants to reach.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub enum Choice {
    /// The panes in the tab that is shown.
    #[default]
    Tab,
    All,
    /// Panes that no longer exist are ignored.
    Chosen(BTreeSet<PaneId>),
}

/// A pane as far as sending is concerned.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Candidate {
    pub pane: PaneId,
    pub name: String,
    /// It is in the tab that is shown.
    pub in_tab: bool,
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
    pub fn pick(&self, panes: &[Candidate]) -> Targets {
        let mut targets = Targets::default();
        for candidate in panes {
            let wanted = match self {
                Self::Tab => candidate.in_tab,
                Self::All => true,
                Self::Chosen(chosen) => chosen.contains(&candidate.pane),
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

    /// All of them, connected or not.
    pub fn panes(&self) -> BTreeSet<PaneId> {
        let all = self.receiving.iter().chain(&self.skipped);
        all.map(|target| target.pane).collect()
    }

    pub fn needs_confirmation(&self) -> bool {
        self.receiving.len() > SEND_WITHOUT_ASKING
    }
}

/// Lines ready to be sent.
#[derive(Clone)]
pub struct Lines(Zeroizing<String>);

impl Lines {
    /// Drops blank lines at the end, and control characters other than tabs.
    /// `None` if nothing is left.
    pub fn new(text: &str) -> Option<Self> {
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
        // Spaces at the end of the last line with text are kept.
        let text_end = clean.trim_end().len();
        if text_end == 0 {
            return None;
        }
        let end = clean[text_end..]
            .find('\n')
            .map_or(clean.len(), |n| text_end + n);
        clean.truncate(end);
        Some(Self(clean))
    }

    pub fn text(&self) -> &str {
        &self.0
    }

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

/// What the Send button will do.
pub fn button_text(lines: usize, sessions: usize) -> String {
    match lines {
        0 => format!("Send to {sessions}"),
        1 => format!("Send 1 line to {sessions}"),
        _ => format!("Send {lines} lines to {sessions}"),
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
            connected,
        })
        .into()
    }

    fn picked(choice: &Choice) -> (Vec<PaneId>, Vec<PaneId>) {
        let targets = choice.pick(&candidates());
        let ids = |targets: &[Target]| targets.iter().map(|t| t.pane).collect();
        (ids(&targets.receiving), ids(&targets.skipped))
    }

    #[test]
    fn picks_the_targets() {
        assert_eq!(picked(&Choice::default()), (vec![1], vec![2]));
        assert_eq!(picked(&Choice::All), (vec![1, 3], vec![2, 4]));
        assert_eq!(picked(&Choice::Chosen([3, 4].into())), (vec![3], vec![4]));
        // A pane that was closed.
        assert_eq!(picked(&Choice::Chosen([1, 9].into())), (vec![1], vec![]));
        assert_eq!(picked(&Choice::Chosen([].into())), (vec![], vec![]));
        let targets = Choice::All.pick(&candidates());
        assert_eq!(targets.panes(), [1, 2, 3, 4].into());
        assert!(targets.receives(3) && !targets.receives(4));
    }

    #[test]
    fn asks_above_five_connected_sessions() {
        let targets = |connected: u64| {
            let panes: Vec<_> = (0..20)
                .map(|pane| Candidate {
                    pane,
                    name: String::new(),
                    in_tab: true,
                    connected: pane < connected,
                })
                .collect();
            Choice::Tab.pick(&panes)
        };
        assert!(!targets(5).needs_confirmation());
        assert!(targets(6).needs_confirmation());
    }

    fn sent(text: &str) -> Option<(usize, String)> {
        let lines = Lines::new(text)?;
        Some((lines.count(), String::from_utf8(lines.bytes()).unwrap()))
    }

    #[test]
    fn sends_lines_in_order() {
        assert_eq!(sent("uptime"), Some((1, "uptime\r".into())));
        assert_eq!(sent("a\nb\nc"), Some((3, "a\rb\rc\r".into())));
        // Blank lines are dropped at the end only, and indents stay.
        assert_eq!(
            sent("\n  a \n\n b  \n\n  \n"),
            Some((4, "\r  a \r\r b  \r".into()))
        );
        assert_eq!(sent("a\r\nb\rc\u{2029}d"), Some((4, "a\rb\rc\rd\r".into())));
        for nothing in ["", "\n\n", "  \n\t", "\x1b\x03"] {
            assert_eq!(sent(nothing), None, "{nothing:?}");
        }
    }

    #[test]
    fn removes_control_characters() {
        assert_eq!(
            sent("a\x1b[201~\x03b\tc\u{9b}é"),
            Some((1, "a[201~b\tcé\r".into()))
        );
    }

    #[test]
    fn says_what_happens() {
        assert_eq!(button_text(3, 4), "Send 3 lines to 4");
        assert_eq!(button_text(1, 1), "Send 1 line to 1");
        assert_eq!(button_text(0, 2), "Send to 2");
        assert_eq!(report(3, &[]), "Sent to 3 of 3.");
        assert_eq!(
            report(7, &["db-02".into()]),
            "Sent to 7 of 8. Skipped: db-02."
        );
    }

    #[test]
    fn brings_back_earlier_commands() {
        let mut history = History::default();
        assert!(history.older("draft").is_none());
        assert!(history.newer().is_none());
        for text in ["one", "two", "two"] {
            history.add(Lines::new(text).unwrap());
        }
        assert_eq!(history.older("draft"), Some("two"));
        assert_eq!(history.older("two"), Some("one"));
        assert_eq!(history.older("one"), Some("one"));
        assert_eq!(history.newer().unwrap().as_str(), "two");
        assert_eq!(history.newer().unwrap().as_str(), "draft");
        assert!(history.newer().is_none());
        for number in 0..=HISTORY_LENGTH {
            history.add(Lines::new(&number.to_string()).unwrap());
        }
        assert_eq!(history.sent.len(), HISTORY_LENGTH);
    }
}
