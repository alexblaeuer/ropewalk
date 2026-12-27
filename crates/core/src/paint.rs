//! Puts colour codes for highlighted words into the output of a server.
//!
//! VTE cannot colour matches itself. So the output is followed here just far
//! enough to know the current colours, whether a full-screen program runs, and
//! whether the cursor has been moved within the line. Only text that is simply
//! added to a line is coloured. Everything else passes through unchanged, and
//! without a match the output is the same byte for byte.

use std::sync::Arc;
use std::time::Duration;

use vte_parser::{Params, Parser, Perform};

use crate::highlight::{Highlighter, Ink, Look, Match};

/// How long an unfinished word may be held back.
pub(crate) const HOLD: Duration = Duration::from_millis(20);
/// Longer words are not held back.
const MAX_HELD: usize = 1024;
/// Longer lines are looked at in parts.
const MAX_LINE: usize = 8 * 1024;
/// Longer sequences, for example pictures, are not kept together.
const MAX_SEQUENCE: usize = 4 * 1024;

/// A colour as the server has set it. The three ways are kept apart, because
/// the terminal may show them differently.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
enum Color {
    #[default]
    Default,
    /// 30 to 37 and 90 to 97, as 0 to 15.
    Basic(u8),
    Indexed(u8),
    Rgb(u8, u8, u8),
}

/// Collects the codes of one sequence.
struct Codes<'a> {
    out: &'a mut Vec<u8>,
    any: bool,
}

impl<'a> Codes<'a> {
    fn new(out: &'a mut Vec<u8>) -> Self {
        Self { out, any: false }
    }

    fn add(&mut self, code: u8) {
        self.out
            .extend_from_slice(if self.any { b";" } else { b"\x1b[" });
        self.any = true;
        for (unit, digit) in [(100, code / 100), (10, code / 10 % 10), (1, code % 10)] {
            if code >= unit || unit == 1 {
                self.out.push(b'0' + digit);
            }
        }
    }

    /// `base` is 30 for the text and 40 for the background.
    fn add_color(&mut self, base: u8, color: Color) {
        match color {
            Color::Default => self.add(base + 9),
            Color::Basic(n @ 0..8) => self.add(base + n),
            Color::Basic(n) => self.add(base + 60 + (n - 8)),
            Color::Indexed(n) => [base + 8, 5, n].into_iter().for_each(|n| self.add(n)),
            Color::Rgb(r, g, b) => [base + 8, 2, r, g, b].into_iter().for_each(|n| self.add(n)),
        }
    }

    fn end(self) {
        // Without a code, this would mean "reset everything".
        if self.any {
            self.out.push(b'm');
        }
    }
}

/// The part of the current look that a highlight changes.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
struct Style {
    text: Color,
    background: Color,
    bold: bool,
    dim: bool,
    /// A colour was set in a way that we do not understand. Until the next
    /// reset, nothing is coloured, because it could not be restored.
    unknown: bool,
}

impl Style {
    fn apply(look: Look, out: &mut Vec<u8>) {
        let mut codes = Codes::new(out);
        let basic = |ink: Ink| Color::Basic(ink.number());
        if let Some(ink) = look.text {
            codes.add_color(30, basic(ink));
        }
        if let Some(ink) = look.background {
            codes.add_color(40, basic(ink));
        }
        if look.bold {
            codes.add(22);
            codes.add(1);
        }
        codes.end();
    }

    /// Takes back what [`Self::apply`] has changed.
    fn restore(self, look: Look, out: &mut Vec<u8>) {
        let mut codes = Codes::new(out);
        if look.text.is_some() {
            codes.add_color(30, self.text);
        }
        if look.background.is_some() {
            codes.add_color(40, self.background);
        }
        if look.bold {
            codes.add(22);
            if self.bold {
                codes.add(1);
            }
            if self.dim {
                codes.add(2);
            }
        }
        codes.end();
    }

    fn change(&mut self, params: &Params) {
        let mut params = params.iter();
        while let Some(param) = params.next() {
            match param[0] {
                0 => *self = Self::default(),
                1 => self.bold = true,
                2 => self.dim = true,
                22 => (self.bold, self.dim) = (false, false),
                n @ 30..=37 => self.text = Color::Basic(n as u8 - 30),
                39 => self.text = Color::Default,
                n @ 40..=47 => self.background = Color::Basic(n as u8 - 40),
                49 => self.background = Color::Default,
                n @ 90..=97 => self.text = Color::Basic(n as u8 - 90 + 8),
                n @ 100..=107 => self.background = Color::Basic(n as u8 - 100 + 8),
                // 58 is the colour of the underline, which we do not change.
                n @ (38 | 48 | 58) => {
                    let color = if param.len() > 1 {
                        color(&param[1..])
                    } else {
                        let mut next = || params.next().filter(|p| p.len() == 1).map(|p| p[0]);
                        match next() {
                            Some(5) => next().and_then(|n| color(&[5, n])),
                            Some(2) => match (next(), next(), next()) {
                                (Some(r), Some(g), Some(b)) => color(&[2, r, g, b]),
                                _ => None,
                            },
                            _ => None,
                        }
                    };
                    match (n, color) {
                        (38, Some(color)) => self.text = color,
                        (48, Some(color)) => self.background = color,
                        (_, Some(_)) => {}
                        (_, None) => {
                            self.unknown = true;
                            return;
                        }
                    }
                }
                _ => {}
            }
        }
    }
}

fn color(values: &[u16]) -> Option<Color> {
    let byte = |n: u16| u8::try_from(n).ok();
    match *values {
        [5, n] => Some(Color::Indexed(byte(n)?)),
        [2, r, g, b] | [2, _, r, g, b] => Some(Color::Rgb(byte(r)?, byte(g)?, byte(b)?)),
        _ => None,
    }
}

/// What a finished sequence means for the current line.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Effect {
    /// The sequence goes on.
    Unfinished,
    /// The text of the line stays as it is, and the cursor where it is.
    None,
    /// The cursor may be somewhere else.
    Moved,
    /// Ended without a meaning, and something was printed or executed.
    Broken { printed: bool },
}

/// What the terminal remembers.
struct State {
    style: Style,
    /// The alternate screen is shown: a full-screen program is running.
    full_screen: bool,
    /// Saved with the cursor, separately for each screen.
    saved: [Style; 2],
    effect: Effect,
}

impl State {
    fn save(&mut self) {
        self.saved[usize::from(self.full_screen)] = self.style;
    }

    fn restore(&mut self) {
        self.style = self.saved[usize::from(self.full_screen)];
    }

    fn set_mode(&mut self, mode: u16, on: bool) -> Effect {
        match mode {
            47 | 1047 => self.full_screen = on,
            1048 if on => {
                self.save();
                return Effect::None;
            }
            1048 => self.restore(),
            1049 if on => {
                self.save();
                self.full_screen = true;
            }
            1049 => {
                self.full_screen = false;
                self.restore();
            }
            // Keys, look of the cursor, wrapping, mouse, focus, paste and
            // drawing in one step.
            1 | 7 | 12 | 25 | 66 | 1000..=1007 | 1015 | 1016 | 1034 | 2004 | 2026 | 2031 => {
                return Effect::None;
            }
            _ => {}
        }
        Effect::Moved
    }
}

impl Perform for State {
    fn print(&mut self, _: char) {
        self.effect = Effect::Broken { printed: true };
    }

    fn execute(&mut self, _: u8) {
        self.effect = Effect::Broken { printed: false };
    }

    fn osc_dispatch(&mut self, _: &[&[u8]], bell_terminated: bool) {
        // Otherwise ESC \ follows, which is reported on its own.
        if bell_terminated {
            self.effect = Effect::None;
        }
    }

    fn csi_dispatch(&mut self, params: &Params, intermediates: &[u8], ignore: bool, action: char) {
        let first = params.iter().next().map_or(0, |param| param[0]);
        self.effect = match (intermediates, action) {
            ([], 'm') => {
                self.style.change(params);
                self.style.unknown |= ignore;
                Effect::None
            }
            (b"?", 'h' | 'l') if !ignore => {
                let mut effect = Effect::None;
                for param in params {
                    if self.set_mode(param[0], action == 'h') == Effect::Moved {
                        effect = Effect::Moved;
                    }
                }
                effect
            }
            // `grep` sends this around each match.
            ([], 'K') if first == 0 => Effect::None,
            ([], 's') => {
                self.save();
                Effect::None
            }
            ([], 'u') => {
                self.restore();
                Effect::Moved
            }
            (b"!", 'p') => {
                self.style = Style::default();
                self.saved = Default::default();
                Effect::Moved
            }
            // Questions, titles, shape of the cursor and keyboard modes.
            (_, 'c' | 'n' | 't' | 'q') | (b">" | b"<" | b"=" | b"?", 'm' | 'u') => Effect::None,
            _ => Effect::Moved,
        };
    }

    fn esc_dispatch(&mut self, intermediates: &[u8], _: bool, byte: u8) {
        self.effect = match (intermediates, byte) {
            ([], b'7') => {
                self.save();
                Effect::None
            }
            ([], b'8') => {
                self.restore();
                Effect::Moved
            }
            ([], b'c') => {
                self.style = Style::default();
                self.saved = Default::default();
                self.full_screen = false;
                Effect::Moved
            }
            // End of a sequence, keypad modes and the usual character set.
            ([], b'\\' | b'=' | b'>') | (b"(" | b")", b'B') => Effect::None,
            _ => Effect::Moved,
        };
    }
}

/// A piece of what is not shown yet.
enum Piece {
    /// So many bytes of the line.
    Text(usize),
    /// So many bytes that are not text, and the style after them.
    Other(usize, Style),
}

pub(crate) struct Painter {
    highlighter: Option<Arc<Highlighter>>,
    parser: Parser,
    state: State,
    /// Outside of any sequence. Then text does not need the parser.
    ground: bool,
    /// Text can be coloured. Ends when the cursor is moved, until the next line.
    clean: bool,
    /// Nothing has arrived for this line.
    fresh: bool,
    /// The cursor is at the start of the line. Only a line feed may follow.
    returned: bool,
    /// Text of the current line. The start of a long line may be missing.
    line: String,
    /// How much of `line` was shown.
    shown: usize,
    /// All bytes that were not shown, and what they are.
    waiting: Vec<u8>,
    pieces: Vec<Piece>,
    /// The style before `waiting`.
    style: Style,
    /// Start of the unfinished sequence. The terminal could not show anything
    /// for it either.
    sequence: Vec<u8>,
    /// Start of an unfinished character.
    character: Vec<u8>,
    /// Start and rule of the match at the end of what was shown.
    open: Option<(usize, usize)>,
    out: Vec<u8>,
}

impl Painter {
    pub fn new() -> Self {
        Self {
            highlighter: None,
            parser: Parser::new(),
            state: State {
                style: Style::default(),
                full_screen: false,
                saved: Default::default(),
                effect: Effect::None,
            },
            ground: true,
            clean: false,
            fresh: true,
            returned: false,
            line: String::new(),
            shown: 0,
            waiting: Vec::new(),
            pieces: Vec::new(),
            style: Style::default(),
            sequence: Vec::new(),
            character: Vec::new(),
            open: None,
            out: Vec::new(),
        }
    }

    /// Applies from the next line on. Returns what was held back.
    pub fn set(&mut self, highlighter: Option<Arc<Highlighter>>) -> Vec<u8> {
        let fresh = self.fresh;
        self.leave_line();
        self.highlighter = highlighter;
        if fresh {
            self.start_line();
        }
        std::mem::take(&mut self.out)
    }

    /// Whether [`Self::release`] has something to show.
    pub fn is_holding(&self) -> bool {
        !self.waiting.is_empty()
    }

    /// Shows an unfinished word as it is.
    pub fn release(&mut self) -> Vec<u8> {
        if self.clean {
            let matches = self.matches();
            self.show(self.line.len(), &matches);
        }
        std::mem::take(&mut self.out)
    }

    /// Everything that is left, also what makes no sense.
    pub fn finish(&mut self) -> Vec<u8> {
        self.leave_line();
        std::mem::take(&mut self.out)
    }

    /// Returns what can be shown now.
    pub fn paint(&mut self, bytes: &[u8]) -> Vec<u8> {
        let joined;
        let mut rest = bytes;
        if !self.character.is_empty() {
            joined = [&std::mem::take(&mut self.character), bytes].concat();
            rest = &joined;
        }
        while let Some(&first) = rest.first() {
            let length = if !self.ground {
                self.go_on_with_sequence(first);
                1
            } else if is_control(first) {
                self.control(first);
                1
            } else {
                let end = rest.iter().position(|b| is_control(*b));
                let end = end.unwrap_or(rest.len());
                self.text(&rest[..end], end == rest.len());
                end
            };
            rest = &rest[length..];
        }
        if self.clean && !self.waiting.is_empty() {
            self.show_finished_words();
        }
        std::mem::take(&mut self.out)
    }

    fn control(&mut self, byte: u8) {
        match byte {
            b'\n' | 0x0b | 0x0c => {
                if self.clean {
                    self.other(&[byte]);
                    let matches = self.matches();
                    self.show(self.line.len(), &matches);
                } else {
                    self.out.push(byte);
                }
                self.start_line();
            }
            b'\t' => self.text(b"\t", false),
            b'\r' => {
                self.other(b"\r");
                // At the start of the line, it changes nothing. Bash sends one
                // before the output of each command.
                self.returned = !self.line.is_empty();
            }
            0x1b => {
                self.ground = false;
                self.go_on_with_sequence(byte);
            }
            // Bell and others that the terminal does not show.
            0 | 7 | 0x0f | 0x7f => self.other(&[byte]),
            _ => {
                self.leave_line();
                self.out.push(byte);
            }
        }
    }

    fn go_on_with_sequence(&mut self, byte: u8) {
        self.fresh = false;
        self.state.effect = Effect::Unfinished;
        self.parser.advance(&mut self.state, &[byte]);
        if self.clean {
            self.sequence.push(byte);
        } else {
            self.out.push(byte);
        }
        match self.state.effect {
            Effect::Unfinished => {
                if self.sequence.len() > MAX_SEQUENCE {
                    self.leave_line();
                }
            }
            Effect::None => {
                self.ground = true;
                if self.clean {
                    let sequence = std::mem::take(&mut self.sequence);
                    self.other(&sequence);
                }
            }
            Effect::Moved => {
                self.ground = true;
                self.leave_line();
            }
            Effect::Broken { printed } => {
                self.ground = printed;
                self.leave_line();
            }
        }
    }

    /// Bytes that are not text, with the style as it is after them.
    fn other(&mut self, bytes: &[u8]) {
        self.fresh = false;
        if self.clean {
            self.waiting.extend_from_slice(bytes);
            self.pieces
                .push(Piece::Other(bytes.len(), self.state.style));
        } else {
            self.out.extend_from_slice(bytes);
        }
    }

    /// `last` means that more may follow with the next bytes.
    fn text(&mut self, bytes: &[u8], last: bool) {
        self.fresh = false;
        if self.clean && self.returned {
            // This overwrites the line.
            self.leave_line();
        }
        if !self.clean {
            self.out.extend_from_slice(bytes);
            return;
        }
        let (text, character) = match std::str::from_utf8(bytes) {
            Ok(text) => (text, &bytes[bytes.len()..]),
            Err(error) if last && error.error_len().is_none() => {
                let (text, character) = bytes.split_at(error.valid_up_to());
                (std::str::from_utf8(text).unwrap_or_default(), character)
            }
            Err(_) => {
                self.leave_line();
                self.out.extend_from_slice(bytes);
                return;
            }
        };
        // The second set of control characters can start a sequence, too.
        if !text.is_ascii() && text.contains(|c| ('\u{80}'..='\u{9f}').contains(&c)) {
            self.leave_line();
            self.out.extend_from_slice(bytes);
            return;
        }
        self.character = character.to_vec();
        if text.is_empty() {
            return;
        }
        self.line.push_str(text);
        self.waiting.extend_from_slice(text.as_bytes());
        match self.pieces.last_mut() {
            Some(Piece::Text(length)) => *length += text.len(),
            _ => self.pieces.push(Piece::Text(text.len())),
        }
        if self.line.len() > MAX_LINE {
            let matches = self.matches();
            self.show(self.line.len(), &matches);
            // The last character tells whether a word starts after it.
            let kept = self.line.pop();
            self.line.clear();
            self.line.extend(kept);
            self.shown = self.line.len();
            self.open = None;
        }
    }

    fn start_line(&mut self) {
        self.line.clear();
        self.shown = 0;
        self.open = None;
        self.returned = false;
        self.fresh = true;
        self.clean = self.highlighter.is_some() && !self.state.full_screen;
        self.style = self.state.style;
    }

    /// From here on, nothing is coloured until the next line.
    fn leave_line(&mut self) {
        if self.clean {
            let matches = self.matches();
            self.show(self.line.len(), &matches);
        }
        self.out.append(&mut self.sequence);
        self.out.append(&mut self.character);
        self.clean = false;
        self.fresh = false;
    }

    fn matches(&self) -> Vec<Match> {
        match &self.highlighter {
            Some(highlighter) if self.shown < self.line.len() => highlighter.find(&self.line),
            _ => Vec::new(),
        }
    }

    /// Holds back the last word, because more of it may follow.
    fn show_finished_words(&mut self) {
        let matches = self.matches();
        let end = self.line.len();
        let word = self
            .line
            .char_indices()
            .rfind(|(_, c)| c.is_whitespace())
            .map_or(0, |(at, c)| at + c.len_utf8());
        // Once its start was shown, waiting for the rest is of no use.
        let hold = word < end && word >= self.shown && end - word <= MAX_HELD;
        let mut to = if hold { word } else { end };
        if hold
            && let Some(cut) = matches.iter().find(|m| m.range.contains(&to))
            && cut.range.start >= self.shown
        {
            to = cut.range.start;
        }
        self.show(to, &matches);
    }

    /// Shows the line up to `to`, with colours.
    fn show(&mut self, to: usize, matches: &[Match]) {
        let Some(highlighter) = self.highlighter.clone() else {
            return;
        };
        let (from, open) = (self.shown, self.open);
        // Half a word is not coloured, unless its start is.
        let useful = |m: &&Match| {
            m.range.end > from
                && m.range.start < to
                && (m.range.start >= from || open == Some((m.range.start, m.rule)))
        };
        let mut matches = matches.iter().filter(useful).peekable();
        if matches.peek().is_none() && to == self.line.len() {
            self.out.append(&mut self.waiting);
            self.pieces.clear();
            self.style = self.state.style;
            self.shown = to;
            self.open = None;
            return;
        }

        let mut now: Option<Look> = None;
        let mut at = 0;
        let mut done = 0;
        for piece in &mut self.pieces {
            match piece {
                Piece::Other(length, after) => {
                    if let Some(look) = now.take() {
                        self.style.restore(look, &mut self.out);
                    }
                    self.out.extend_from_slice(&self.waiting[at..at + *length]);
                    at += *length;
                    self.style = *after;
                }
                Piece::Text(length) => {
                    let end = to.min(self.shown + *length);
                    *length -= end - self.shown;
                    while self.shown < end {
                        while matches.next_if(|m| m.range.end <= self.shown).is_some() {}
                        let (look, until) = match matches.peek() {
                            Some(m) if m.range.start <= self.shown => {
                                (Some(highlighter.look(m.rule)), m.range.end)
                            }
                            Some(m) => (None, m.range.start),
                            None => (None, end),
                        };
                        let look = look.filter(|_| !self.style.unknown);
                        if now != look {
                            if let Some(old) = now.take() {
                                self.style.restore(old, &mut self.out);
                            }
                            if let Some(look) = look {
                                Style::apply(look, &mut self.out);
                            }
                            now = look;
                        }
                        let count = until.min(end) - self.shown;
                        self.out.extend_from_slice(&self.waiting[at..at + count]);
                        at += count;
                        self.shown += count;
                    }
                    if *length > 0 {
                        break;
                    }
                }
            }
            done += 1;
        }
        if let Some(look) = now {
            self.style.restore(look, &mut self.out);
        }
        self.pieces.drain(..done);
        self.waiting.drain(..at);
        if self.shown > from {
            self.open = matches
                .find(|m| m.range.end >= to)
                .map(|m| (m.range.start, m.rule));
        }
    }
}

fn is_control(byte: u8) -> bool {
    byte < 0x20 || byte == 0x7f
}

#[cfg(test)]
mod tests {
    use std::sync::LazyLock;

    use super::*;
    use crate::highlight::{HighlightSet, Rule};
    use crate::tree::Id;

    /// Highlights "error" in red, "link down" in bold on blue, and long words
    /// that start with "x".
    fn painter() -> Painter {
        // Compiling takes long compared to the tests.
        static SET: LazyLock<Arc<Highlighter>> = LazyLock::new(|| Arc::new(highlighter()));
        let mut painter = Painter::new();
        painter.set(Some(SET.clone()));
        painter
    }

    fn highlighter() -> Highlighter {
        let rule = |pattern: &str, text, background, bold| Rule {
            pattern: pattern.into(),
            regex: true,
            text,
            background,
            bold,
            ..Rule::default()
        };
        let set = HighlightSet {
            id: Id::new_v4(),
            name: "test".into(),
            rules: vec![
                rule("error", Some(Ink::Red), None, false),
                rule("link down", None, Some(Ink::Blue), true),
                rule("x[a-z]+", Some(Ink::BrightCyan), None, false),
            ],
        };
        set.compile().unwrap()
    }

    fn text(bytes: Vec<u8>) -> String {
        String::from_utf8_lossy(&bytes).replace('\x1b', "^")
    }

    fn whole(input: &str) -> String {
        let mut painter = painter();
        let mut out = painter.paint(input.as_bytes());
        out.extend(painter.finish());
        text(out)
    }

    #[test]
    fn colours_a_prompt_that_waits_for_input() {
        let set = HighlightSet::cisco_ios_xe().compile().unwrap();
        let mut painter = Painter::new();
        painter.set(Some(Arc::new(set)));
        let mut out = painter.paint(b"\r\nsw1(config)#");
        out.extend(painter.release());
        // The echo of what is typed keeps its colours.
        for key in [b"e", b"n", b"d"] {
            out.extend(painter.paint(key));
            out.extend(painter.release());
        }
        out.extend(painter.paint(b"\r\nsw1#"));
        out.extend(painter.release());
        assert_eq!(
            text(out),
            "\r\n^[95;22;1msw1(config)#^[39;22mend\r\n^[36msw1#^[39m"
        );
    }

    #[test]
    fn colours_a_match_and_restores_the_default() {
        assert_eq!(whole("an error here\r\n"), "an ^[31merror^[39m here\r\n");
        assert_eq!(whole("link down\n"), "^[44;22;1mlink down^[49;22m\n");
        // Also at the end, without a line feed
        assert_eq!(whole("error"), "^[31merror^[39m");
    }

    #[test]
    fn restores_the_colours_that_were_active() {
        for (before, after) in [
            ("32", "32"),
            ("1;93", "93"),
            ("38;5;208", "38;5;208"),
            ("38;2;1;2;3", "38;2;1;2;3"),
            ("38:2::1:2:3", "38;2;1;2;3"),
            ("38:5:7;48;5;9", "38;5;7"),
            ("32;0", "39"),
            ("", "39"),
        ] {
            assert_eq!(
                whole(&format!("^[{before}ma error b\n").replace('^', "\x1b")),
                format!("^[{before}ma ^[31merror^[{after}m b\n")
            );
        }
        assert_eq!(
            whole("\x1b[1;2;45mlink down\n"),
            "^[1;2;45m^[44;22;1mlink down^[45;22;1;2m\n"
        );
    }

    #[test]
    fn does_nothing_where_the_colours_are_not_known() {
        for input in ["\x1b[38;7merror\n", "\x1b[38;5;999merror\n"] {
            assert_eq!(whole(input), input.replace('\x1b', "^"));
        }
        assert_eq!(
            whole("\x1b[38;7m\x1b[0merror\n"),
            "^[38;7m^[0m^[31merror^[39m\n"
        );
    }

    #[test]
    fn a_match_can_contain_colour_changes() {
        assert_eq!(whole("er\x1b[32mror\n"), "^[31mer^[39m^[32m^[31mror^[32m\n");
        // As `grep` does it
        assert_eq!(
            whole("an \x1b[01;31m\x1b[Kerr\x1b[m\x1b[Kor\n"),
            "an ^[01;31m^[K^[31merr^[31m^[m^[K^[31mor^[39m\n"
        );
    }

    #[test]
    fn a_match_can_arrive_in_pieces() {
        let mut painter = painter();
        assert_eq!(text(painter.paint(b"an er")), "an ");
        assert!(painter.is_holding());
        assert_eq!(text(painter.paint(b"ror ")), "^[31merror^[39m ");
        assert!(!painter.is_holding());
        // Too late: the start was shown already
        assert_eq!(text(painter.paint(b"er")), "");
        assert_eq!(text(painter.release()), "er");
        assert_eq!(text(painter.paint(b"ror ")), "ror ");
        // Goes on in the same colour
        assert_eq!(text(painter.paint(b"xab")), "");
        assert_eq!(text(painter.release()), "^[96mxab^[39m");
        assert_eq!(text(painter.paint(b"cd ef")), "^[96mcd^[39m ");
    }

    #[test]
    fn typing_is_not_held_back() {
        let mut painter = painter();
        assert_eq!(text(painter.paint(b"user@host:~$ ")), "user@host:~$ ");
        painter.paint(b"l");
        assert_eq!(text(painter.release()), "l");
        assert_eq!(text(painter.paint(b"s")), "s");
    }

    #[test]
    fn full_screen_programs_are_left_alone() {
        for mode in ["1049", "1047", "47", "1;1049"] {
            let screen = format!("\x1b[?{mode}h\x1b[Herror\r\nerror\r\n\x1b[?{mode}l");
            let out = whole(&format!("{screen}\r\nerror\n"));
            let screen = screen.replace('\x1b', "^");
            assert_eq!(out, format!("{screen}\r\n^[31merror^[39m\n"));
        }
    }

    #[test]
    fn colours_come_back_after_a_full_screen_program() {
        let out = whole("\x1b[32m\x1b[?1049h\x1b[35mx\n\x1b[?1049l\nerror\n");
        assert!(out.ends_with("\n^[31merror^[32m\n"), "{out}");
        let out = whole("\x1b[32m\x1b7\x1b[35m\x1b8\nerror\n");
        assert!(out.ends_with("\n^[31merror^[32m\n"), "{out}");
    }

    #[test]
    fn lines_with_a_moved_cursor_are_left_alone() {
        for moved in [
            "50%\rerror",
            "\x1b[5Gerror",
            "\x1b[2K error",
            "ab\x08 error",
            "\x1bMerror",
            "\u{9b}Kerror",
            "\x1b(0error",
        ] {
            let out = whole(&format!("{moved} error\nerror\n"));
            let moved = moved.replace('\x1b', "^");
            assert_eq!(out, format!("{moved} error\n^[31merror^[39m\n"));
        }
        // What came before the movement is coloured
        assert_eq!(whole("error\x1b[5Gerror"), "^[31merror^[39m^[5Gerror");
    }

    #[test]
    fn the_first_line_of_a_command_is_coloured() {
        // What bash sends when Enter is pressed
        assert_eq!(
            whole("$ ls\r\n\x1b[?2004l\rerror\r\n"),
            "$ ls\r\n^[?2004l\r^[31merror^[39m\r\n"
        );
    }

    #[test]
    fn harmless_sequences_do_not_matter() {
        for harmless in [
            "\x1b[?2004h",
            "\x1b]0;a title\x07",
            "\x1b]0;a title\x1b\\",
            "\x1b(B\x1b[m",
            "\x07",
            "\x1b[6n",
        ] {
            let out = whole(&format!("{harmless}error\n"));
            let harmless = harmless.replace('\x1b', "^");
            assert_eq!(out, format!("{harmless}^[31merror^[39m\n"));
        }
    }

    #[test]
    fn a_set_can_change_at_any_time() {
        let mut painter = painter();
        let set = painter.highlighter.clone();
        assert_eq!(text(painter.paint(b"an er")), "an ");
        assert_eq!(text(painter.set(None)), "er");
        assert_eq!(
            text(painter.paint(b"ror\nerror\n\x1b[32m")),
            "ror\nerror\n^[32m"
        );
        // The current line is not known, but the colour is
        assert_eq!(text(painter.set(set)), "");
        assert_eq!(
            text(painter.paint(b"error\nerror\n")),
            "error\n^[31merror^[32m\n"
        );
    }

    #[test]
    fn a_long_line_is_coloured_in_parts() {
        let line = "an error ".repeat(20_000);
        let out = whole(&line);
        let count = out.matches("^[31merror^[39m").count();
        assert!(count > 19_900, "{count}");
        assert_eq!(out.replace("^[31m", "").replace("^[39m", ""), line);
    }

    /// Numbers that look random and are always the same.
    fn numbers(mut seed: u64) -> impl FnMut(usize) -> usize {
        move |below| {
            seed ^= seed << 13;
            seed ^= seed >> 7;
            seed ^= seed << 17;
            (seed % below as u64) as usize
        }
    }

    #[test]
    fn output_without_a_match_is_identical_however_it_is_cut() {
        let parts: [&[u8]; 20] = [
            b"plain words",
            b" ",
            b"\r\n",
            b"\n",
            b"\r",
            b"\x1b[1;32m",
            b"\x1b[0m",
            b"\x1b[K",
            "gr\u{fc}\u{df}e \u{4f60}\u{1f600}".as_bytes(),
            b"\xff\xfe",
            b"\xc3",
            b"\x1b",
            b"\x1b[",
            b"\x1b]0;title\x07",
            b"\x1bPq data\x1b\\",
            b"\x18",
            b"\x1b[?1049h",
            b"\x1b[?1049l",
            b"\x08",
            b"\xc2\x9b",
        ];
        let mut number = numbers(42);
        for _ in 0..3000 {
            let input: Vec<u8> = (0..number(30))
                .flat_map(|_| parts[number(20)].to_vec())
                .collect();
            let mut painter = painter();
            let mut out = Vec::new();
            let mut rest = &input[..];
            while !rest.is_empty() {
                let (now, later) = rest.split_at(1 + number(rest.len()));
                out.extend(painter.paint(now));
                if number(3) == 0 {
                    out.extend(painter.release());
                }
                rest = later;
            }
            out.extend(painter.finish());
            assert_eq!(out, input);
        }
    }

    /// What a terminal would show: each character with its style.
    #[derive(Default)]
    struct Screen(Option<State>, Vec<(char, Style)>);

    impl Perform for Screen {
        fn print(&mut self, c: char) {
            self.1.push((c, self.0.as_ref().unwrap().style));
        }
        fn csi_dispatch(&mut self, params: &Params, inter: &[u8], ignore: bool, action: char) {
            self.0
                .as_mut()
                .unwrap()
                .csi_dispatch(params, inter, ignore, action);
        }
    }

    fn shown(bytes: &[u8]) -> Vec<(char, Style)> {
        let mut screen = Screen(Some(Painter::new().state), Vec::new());
        Parser::new().advance(&mut screen, bytes);
        screen.1
    }

    #[test]
    fn everything_around_a_match_keeps_its_colours() {
        let parts = [
            "error",
            "link down",
            "xyz",
            "er",
            "ror",
            " ",
            "\r\n",
            "\x1b[1;32m",
            "\x1b[0m",
            "\x1b[2;44m",
            "\x1b[38;5;99m",
            "plain",
            "\u{fc}",
        ];
        let mut number = numbers(7);
        for _ in 0..3000 {
            let input: String = (0..number(30)).map(|_| parts[number(13)]).collect();
            let mut painter = painter();
            let mut out = Vec::new();
            let mut rest = input.as_bytes();
            while !rest.is_empty() {
                let (now, later) = rest.split_at(1 + number(rest.len()));
                out.extend(painter.paint(now));
                rest = later;
            }
            out.extend(painter.finish());
            let (before, after) = (shown(input.as_bytes()), shown(&out));
            assert_eq!(before.len(), after.len());
            for (before, after) in before.iter().zip(&after) {
                assert_eq!(before.0, after.0);
                let colors = [Color::Basic(1), Color::Basic(14)];
                let coloured =
                    colors.contains(&after.1.text) || after.1.background == Color::Basic(4);
                assert!(before.1 == after.1 || coloured, "{input:?}");
            }
        }
    }
}
