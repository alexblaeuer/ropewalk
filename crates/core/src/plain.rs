//! Turns terminal output into readable text for plain logs.
//!
//! Only the current line is kept, which can cover several rows of the
//! terminal. Everything above it has been written and cannot change any more.

use vte_parser::{Params, Parser, Perform};

/// Second half of a wide character, or the rest of a tab.
const JOINED: char = '\0';
/// Free cell at the end of a row, because a wide character did not fit.
const GAP: char = '\u{1}';
/// Erased or never written. Such cells do not count at the end of a line,
/// other than spaces that were printed.
const BLANK: char = '\u{2}';
const TAB: usize = 8;
/// Longer lines are written in parts, so that the memory stays limited.
const MAX_CELLS: usize = 32 * 1024;
/// Combining characters on a single cell.
const MAX_MARKS: usize = 32;

#[derive(Clone)]
struct Cell {
    base: char,
    marks: String,
}

impl Cell {
    fn new(base: char) -> Self {
        Self {
            base,
            marks: String::new(),
        }
    }
}

pub(crate) struct Cleaner {
    parser: Parser,
    screen: Screen,
}

impl Cleaner {
    pub fn new() -> Self {
        Self {
            parser: Parser::new(),
            screen: Screen {
                cells: Vec::new(),
                at: 0,
                full: false,
                width: 80,
                stamp: String::new(),
                started: false,
                last: None,
                out: String::new(),
            },
        }
    }

    /// Returns the text that is complete. `stamp` is put before each line that
    /// ends here, `width` is the current width of the terminal.
    pub fn clean(&mut self, bytes: &[u8], width: usize, stamp: &str) -> String {
        self.screen.width = width.clamp(2, 10_000);
        stamp.clone_into(&mut self.screen.stamp);
        self.parser.advance(&mut self.screen, bytes);
        std::mem::take(&mut self.screen.out)
    }

    /// The last line, which may have no end.
    pub fn finish(&mut self) -> String {
        self.screen.leave_line();
        std::mem::take(&mut self.screen.out)
    }
}

struct Screen {
    /// The current line over all its rows.
    cells: Vec<Cell>,
    /// Place of the cursor in `cells`. It can be behind the end.
    at: usize,
    /// The row was filled to its end. The cursor still belongs to that row
    /// until the next character is printed, although `at` is behind it.
    full: bool,
    width: usize,
    stamp: String,
    /// Part of the line, or its time, is written already.
    started: bool,
    /// For repeating it.
    last: Option<char>,
    out: String,
}

impl Screen {
    fn row_start(&self) -> usize {
        let at = if self.full { self.at - 1 } else { self.at };
        at - at % self.width
    }

    fn row_end(&self) -> usize {
        self.row_start() + self.width
    }

    fn go(&mut self, at: usize) {
        self.at = at;
        self.full = false;
    }

    /// Goes to a column of the current row, counted from 0.
    fn go_to_column(&mut self, column: usize) {
        self.go(self.row_start() + column.min(self.width - 1));
    }

    fn column(&self) -> usize {
        if self.full {
            self.width - 1
        } else {
            self.at - self.row_start()
        }
    }

    fn start_line(&mut self) {
        if !self.started {
            self.started = true;
            self.out.push_str(&self.stamp);
        }
    }

    fn write_cells(&mut self, count: usize) {
        self.start_line();
        for cell in self.cells.drain(..count) {
            match cell.base {
                JOINED | GAP => {}
                BLANK => self.out.push(' '),
                base => self.out.push(base),
            }
            self.out.push_str(&cell.marks);
        }
    }

    /// Writes the line, also an empty one.
    fn end_line(&mut self) {
        let blank = |cell: &Cell| cell.base == BLANK && cell.marks.is_empty();
        while self.cells.last().is_some_and(blank) {
            self.cells.pop();
        }
        self.write_cells(self.cells.len());
        self.out.push('\n');
        self.started = false;
        self.go(0);
    }

    /// The cursor goes to a part of the screen that is not known here.
    fn leave_line(&mut self) {
        if self.started || !self.cells.is_empty() {
            self.end_line();
        }
        self.go(0);
    }

    /// Replaces what a wide character leaves behind when one half of it goes.
    fn split_at(&mut self, at: usize) {
        if self.cells.get(at).is_none_or(|cell| cell.base != JOINED) {
            return;
        }
        for cell in &mut self.cells[at..] {
            if cell.base != JOINED {
                break;
            }
            *cell = Cell::new(BLANK);
        }
        // Nothing is joined at the very start of a line.
        let mut first = at.saturating_sub(1);
        while first > 0 && self.cells[first].base == JOINED {
            self.cells[first] = Cell::new(BLANK);
            first -= 1;
        }
        self.cells[first] = Cell::new(BLANK);
    }

    fn fill_to(&mut self, len: usize) {
        if self.cells.len() < len {
            self.cells.resize(len, Cell::new(BLANK));
        }
    }

    fn put(&mut self, c: char, width: usize) {
        self.full = false;
        let left = self.width - self.at % self.width;
        if width > left {
            self.fill_to(self.at);
            for _ in 0..left {
                self.put_cell(GAP);
            }
        }
        self.put_cell(c);
        for _ in 1..width {
            self.put_cell(JOINED);
        }
        self.full = self.at.is_multiple_of(self.width);
        if self.cells.len() > MAX_CELLS {
            let rows = self.row_start();
            if rows > 0 {
                self.write_cells(rows);
                self.at -= rows;
            }
        }
    }

    fn put_cell(&mut self, base: char) {
        self.fill_to(self.at);
        if base != JOINED {
            self.split_at(self.at);
        }
        self.split_at(self.at + 1);
        match self.cells.get_mut(self.at) {
            Some(cell) => *cell = Cell::new(base),
            None => self.cells.push(Cell::new(base)),
        }
        self.at += 1;
    }

    fn tab(&mut self) {
        let column = self.column();
        let to = ((column / TAB + 1) * TAB).min(self.width - 1);
        // At the end of the text it is kept as a tab. Further left, it only
        // moves the cursor.
        if self.at == self.cells.len() && !self.full && to > column {
            self.put('\t', to - column);
        } else {
            self.go_to_column(to);
        }
    }

    fn line_feed(&mut self) {
        // Shells use this to go to the next row of a long command.
        if self.row_end() < self.cells.len() {
            let column = self.column();
            self.go(self.row_end() + column);
        } else {
            self.end_line();
        }
    }

    fn up(&mut self, rows: usize) {
        let column = self.column();
        match self.row_start().checked_sub(rows * self.width) {
            Some(start) => self.go(start + column),
            None => {
                self.leave_line();
                self.go(column);
            }
        }
    }

    fn down(&mut self, rows: usize) {
        let column = self.column();
        let start = self.row_start() + rows * self.width;
        if start < self.cells.len() {
            self.go(start + column);
        } else {
            self.leave_line();
            self.go(column);
        }
    }

    /// Empties cells of the current line. At its end they are removed.
    fn erase(&mut self, from: usize, to: usize) {
        self.split_at(from);
        self.split_at(to);
        if to >= self.cells.len() {
            self.cells.truncate(from);
        } else {
            for cell in &mut self.cells[from..to] {
                *cell = Cell::new(BLANK);
            }
        }
    }

    /// Where the cursor is, without the state behind the last column.
    fn place(&self) -> usize {
        self.row_start() + self.column()
    }

    /// Removes cells, and moves the rest of the row to the left.
    fn delete(&mut self, count: usize) {
        let (at, row_end) = (self.place(), self.row_end());
        let count = count.min(row_end - at);
        self.split_at(at);
        self.split_at(at + count);
        self.split_at(row_end);
        let more_rows = self.cells.len() > row_end;
        let len = self.cells.len();
        self.cells.drain(at.min(len)..(at + count).min(len));
        if more_rows {
            let blank = std::iter::repeat_n(Cell::new(BLANK), count);
            self.cells.splice(row_end - count..row_end - count, blank);
        }
    }

    /// Adds empty cells, and moves the rest of the row to the right.
    fn insert(&mut self, count: usize) {
        let (at, row_end) = (self.place(), self.row_end());
        if at >= self.cells.len() {
            return;
        }
        let count = count.min(row_end - at);
        self.split_at(at);
        self.split_at(row_end - count);
        self.split_at(row_end);
        let end = self.cells.len().min(row_end);
        let keep = end.min(row_end - count);
        self.cells.drain(keep..end);
        let blank = std::iter::repeat_n(Cell::new(BLANK), count);
        self.cells.splice(at..at, blank);
    }
}

impl Perform for Screen {
    fn print(&mut self, c: char) {
        if c.is_control() {
            return;
        }
        let width = width(c);
        if width == 0 {
            // Belongs to the character before the cursor.
            let mut at = self.at.min(self.cells.len());
            while at > 0 {
                at -= 1;
                if self.cells[at].base != JOINED {
                    let marks = &mut self.cells[at].marks;
                    if marks.len() < MAX_MARKS {
                        marks.push(c);
                    }
                    break;
                }
            }
            return;
        }
        self.last = Some(c);
        self.put(c, width);
    }

    fn execute(&mut self, byte: u8) {
        match byte {
            b'\n' | 0x0b | 0x0c => self.line_feed(),
            b'\r' => self.go(self.row_start()),
            0x08 => self.go_to_column(self.column().saturating_sub(1)),
            b'\t' => self.tab(),
            _ => {}
        }
    }

    fn csi_dispatch(&mut self, params: &Params, marks: &[u8], ignore: bool, action: char) {
        if ignore {
            return;
        }
        let number = |at: usize| {
            let value = params.iter().nth(at).and_then(|p| p.first());
            usize::from(value.copied().unwrap_or(0))
        };
        if marks == b"?" && matches!(action, 'h' | 'l') {
            // To the screen of a full-screen program, or back.
            if params.iter().any(|p| matches!(p, [47 | 1047 | 1049])) {
                self.leave_line();
            }
            return;
        }
        if !marks.is_empty() {
            return;
        }
        let count = number(0).max(1);
        match action {
            'A' => self.up(count),
            'B' | 'e' => self.down(count),
            'C' | 'a' => self.go_to_column(self.column() + count),
            'D' => self.go_to_column(self.column().saturating_sub(count)),
            'E' => {
                self.down(count);
                self.go(self.row_start());
            }
            'F' => {
                self.up(count);
                self.go(self.row_start());
            }
            'G' | '`' => self.go_to_column(count - 1),
            'H' | 'f' => {
                self.leave_line();
                self.go_to_column(number(1).max(1) - 1);
            }
            'd' => {
                let column = self.column();
                self.leave_line();
                self.go(column);
            }
            'J' => match number(0) {
                0 => self.erase(self.place(), usize::MAX),
                2 => self.leave_line(),
                _ => {}
            },
            'K' => {
                let (start, at, end) = (self.row_start(), self.place(), self.row_end());
                match number(0) {
                    0 => self.erase(at, end),
                    1 => self.erase(start, at + 1),
                    2 => self.erase(start, end),
                    _ => {}
                }
            }
            'P' => self.delete(count),
            '@' => self.insert(count),
            'X' => {
                let at = self.place();
                self.erase(at, (at + count).min(self.row_end()));
            }
            'b' => {
                if let Some(c) = self.last {
                    for _ in 0..count.min(self.width) {
                        self.put(c, width(c));
                    }
                }
            }
            _ => {}
        }
    }

    fn esc_dispatch(&mut self, marks: &[u8], ignore: bool, byte: u8) {
        if ignore || !marks.is_empty() {
            return;
        }
        match byte {
            b'D' => self.line_feed(),
            b'E' => {
                self.line_feed();
                self.go(self.row_start());
            }
            b'M' => self.up(1),
            b'c' => self.leave_line(),
            _ => {}
        }
    }
}

/// Columns that a character takes. Only the common cases: a mistake moves
/// text in a line that was edited, nothing more.
fn width(c: char) -> usize {
    match u32::from(c) {
        0..0x300 => 1,
        0x300..=0x36f
        | 0x483..=0x489
        | 0x591..=0x5bd
        | 0x610..=0x61a
        | 0x64b..=0x65f
        | 0x93c
        | 0x941..=0x948
        | 0x94d
        | 0xe31
        | 0xe34..=0xe3a
        | 0xe47..=0xe4e
        | 0x1ab0..=0x1aff
        | 0x1dc0..=0x1dff
        | 0x200b..=0x200f
        | 0x202a..=0x202e
        | 0x2060..=0x206f
        | 0x20d0..=0x20ff
        | 0x302a..=0x302d
        | 0x3099..=0x309a
        | 0xfe00..=0xfe0f
        | 0xfe20..=0xfe2f
        | 0xfeff
        | 0xe0100..=0xe01ef => 0,
        0x1100..=0x115f
        | 0x231a..=0x231b
        | 0x23e9..=0x23ec
        | 0x23f0
        | 0x23f3
        | 0x25fd..=0x25fe
        | 0x2614..=0x2615
        | 0x2648..=0x2653
        | 0x267f
        | 0x2693
        | 0x26a1
        | 0x26aa..=0x26ab
        | 0x26bd..=0x26be
        | 0x26c4..=0x26c5
        | 0x26ce
        | 0x26d4
        | 0x26ea
        | 0x26f2..=0x26f3
        | 0x26f5
        | 0x26fa
        | 0x26fd
        | 0x2705
        | 0x270a..=0x270b
        | 0x2728
        | 0x274c
        | 0x274e
        | 0x2753..=0x2755
        | 0x2757
        | 0x2795..=0x2797
        | 0x27b0
        | 0x27bf
        | 0x2b1b..=0x2b1c
        | 0x2b50
        | 0x2b55
        | 0x2e80..=0x303e
        | 0x3041..=0x33ff
        | 0x3400..=0x4dbf
        | 0x4e00..=0xa4cf
        | 0xa960..=0xa97f
        | 0xac00..=0xd7a3
        | 0xf900..=0xfaff
        | 0xfe30..=0xfe6f
        | 0xff00..=0xff60
        | 0xffe0..=0xffe6
        | 0x1f18e
        | 0x1f191..=0x1f19a
        | 0x1f200..=0x1f320
        | 0x1f32d..=0x1f335
        | 0x1f337..=0x1f37c
        | 0x1f37e..=0x1f393
        | 0x1f3a0..=0x1f3ca
        | 0x1f3cf..=0x1f3d3
        | 0x1f3e0..=0x1f3f0
        | 0x1f3f4
        | 0x1f3f8..=0x1f43e
        | 0x1f440
        | 0x1f442..=0x1f4fc
        | 0x1f4ff..=0x1f53d
        | 0x1f54b..=0x1f567
        | 0x1f57a
        | 0x1f595..=0x1f596
        | 0x1f5a4
        | 0x1f5fb..=0x1f64f
        | 0x1f680..=0x1f6c5
        | 0x1f6cc
        | 0x1f6d0..=0x1f6d7
        | 0x1f6dc..=0x1f6df
        | 0x1f6eb..=0x1f6ec
        | 0x1f6f4..=0x1f6fc
        | 0x1f7e0..=0x1f7eb
        | 0x1f90c..=0x1f9ff
        | 0x1fa70..=0x1faff
        | 0x20000..=0x3fffd => 2,
        _ => 1,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn at_width(width: usize, output: &str) -> String {
        let whole = {
            let mut cleaner = Cleaner::new();
            cleaner.clean(output.as_bytes(), width, "") + &cleaner.finish()
        };
        // It must not matter how the output is cut.
        let mut cleaner = Cleaner::new();
        let mut pieces = String::new();
        for byte in output.as_bytes() {
            pieces += &cleaner.clean(&[*byte], width, "");
        }
        assert_eq!(pieces + &cleaner.finish(), whole);
        whole
    }

    fn clean(output: &str) -> String {
        at_width(80, output)
    }

    #[test]
    fn removes_colours_titles_and_modes() {
        let output = "\x1b]0;web: ~\x07\x1b[?2004h\x1b[1;32mweb\x1b[0m:~$ ls\r\n\
                      \x1b[?2004l\r\x1b(B\x1b[34mdir\x1b[0m  Zürich\r\n\r\nend\x07";
        assert_eq!(clean(output), "web:~$ ls\ndir  Zürich\n\nend\n");
    }

    #[test]
    fn applies_backspace_and_carriage_return() {
        assert_eq!(clean("$ lx\x08 \x08s\r\n"), "$ ls\n");
        assert_eq!(clean("$ lx\x08\x1b[Ks\r\n"), "$ ls\n");
        assert_eq!(clean("10%\r50%\r100%\r\n"), "100%\n");
        assert_eq!(clean("long text\rshort\x1b[K\r\n"), "short\n");
        // Without erasing, the rest stays, as on the screen.
        assert_eq!(clean("abcdef\rxy\r\n"), "xycdef\n");
        assert_eq!(clean("a\x08\x08\x08b\r\n"), "b\n");
    }

    #[test]
    fn applies_editing_inside_the_line() {
        // Insert, delete, move, jump to a column.
        assert_eq!(clean("$ ct\x08\x1b[1@a\r\n"), "$ cat\n");
        assert_eq!(clean("$ caat\x08\x08\x1b[1P\r\n"), "$ cat\n");
        assert_eq!(clean("abc\x1b[2DX\x1b[CY\r\n"), "aXcY\n");
        assert_eq!(clean("abc\x1b[1GX\x1b[5GY\r\n"), "Xbc Y\n");
        assert_eq!(clean("abcd\x1b[3D\x1b[2X\r\n"), "a  d\n");
        assert_eq!(clean("abcd\x1b[2D\x1b[1K\r\n"), "   d\n");
        assert_eq!(clean("-\x1b[4b\r\n"), "-----\n");
    }

    #[test]
    fn keeps_a_long_command_in_one_line() {
        // What readline sends at the end of a row.
        assert_eq!(at_width(5, "$ abcd \rdef\r\n"), "$ abcdef\n");
        // Going back to the first row and changing something there.
        let output = "$ abcd \rdef\x1b[A\r\x1b[2CX\n\r\x1b[3C\r\nout\r\n";
        assert_eq!(at_width(5, output), "$ Xbcdef\nout\n");
        // The second row is taken away again.
        assert_eq!(
            at_width(5, "$ abcd \r\x1b[K\x1b[A\x1b[4C\r\n\r\n"),
            "$ abc\n\n"
        );
        // A long command is replaced by a short one, row by row.
        assert_eq!(
            at_width(5, "$ abcdef\x1b[A\r$ x\x1b[K\n\r\x1b[K\x1b[A\r\n"),
            "$ x\n"
        );
        // Long output keeps its line as well.
        assert_eq!(at_width(5, "0123456789\r\nx\r\n"), "0123456789\nx\n");
    }

    #[test]
    fn a_shell_that_fills_the_row_before_its_prompt() {
        let output = format!("%{}\r \r\r\x1b[0m\x1b[Jweb% ls\r\n", " ".repeat(79));
        assert_eq!(clean(&output), "web% ls\n");
    }

    #[test]
    fn wide_and_combining_characters() {
        assert_eq!(clean("$ 日本\x08\x08  \x08\x08x\r\n"), "$ 日x \n");
        assert_eq!(clean("日\rx\r\n"), "x\n");
        assert_eq!(clean("日\x08x\r\n"), " x\n");
        assert_eq!(clean("e\u{301}a\r\n"), "e\u{301}a\n");
        assert_eq!(at_width(3, "ab日c\r\n"), "ab日c\n");
    }

    #[test]
    fn tabs_stay_tabs() {
        assert_eq!(clean("a\tb\t\tc\r\n"), "a\tb\t\tc\n");
        assert_eq!(clean("abcdefghij\r\tX\r\n"), "abcdefghXj\n");
        assert_eq!(clean("a\tb\r\x1b[3CX\r\n"), "a  X    b\n");
    }

    #[test]
    fn moving_elsewhere_starts_a_new_line() {
        assert_eq!(clean("$ \x1b[H\x1b[2J$ ls\r\n"), "$ \n$ ls\n");
        assert_eq!(clean("a\r\nb\x1b[2Ac\r\n"), "a\nb\n c\n");
        assert_eq!(clean("$ vi\r\n\x1b[?1049hx\x1b[?1049l$ "), "$ vi\nx\n$ \n");
    }

    #[test]
    fn writes_each_line_as_soon_as_it_is_complete() {
        let mut cleaner = Cleaner::new();
        assert_eq!(cleaner.clean(b"on", 80, "1 "), "");
        assert_eq!(cleaner.clean(b"e\r\n\r\ntwo", 80, "2 "), "2 one\n2 \n");
        assert_eq!(cleaner.finish(), "2 two\n");
        assert_eq!(cleaner.finish(), "");
    }

    #[test]
    fn a_line_without_end_needs_little_memory() {
        let mut cleaner = Cleaner::new();
        let mut text = String::new();
        for _ in 0..100 {
            text += &cleaner.clean(&[b'x'; 10_000], 80, "now ");
            assert!(cleaner.screen.cells.len() <= MAX_CELLS + 1);
        }
        text += &cleaner.finish();
        assert_eq!(text, format!("now {}\n", "x".repeat(1_000_000)));
    }

    #[test]
    fn survives_any_input() {
        // Simple random numbers, the same in each run.
        let mut state = 1_u32;
        let mut random = |below: usize| {
            state = state.wrapping_mul(1_664_525).wrapping_add(1_013_904_223);
            (state >> 8) as usize % below
        };
        let parts = [
            "a",
            "日",
            "e\u{301}",
            "\t",
            "\r",
            "\n",
            "\x08",
            "\x1b[K",
            "\x1b[1K",
            "\x1b[2K",
            "\x1b[J",
            "\x1b[2J",
            "\x1b[3P",
            "\x1b[65535P",
            "\x1b[2@",
            "\x1b[65535@",
            "\x1b[A",
            "\x1b[65535A",
            "\x1b[B",
            "\x1b[C",
            "\x1b[65535C",
            "\x1b[3D",
            "\x1b[9G",
            "\x1b[3X",
            "\x1b[9b",
            "\x1b[5;5H",
            "\x1bM",
            "\x1bD",
            "\x1bE",
            "\x1b[d",
            "\x1b[E",
            "\x1b[F",
            "12345678",
        ];
        let mut cleaner = Cleaner::new();
        for _ in 0..200_000 {
            let part = parts[random(parts.len())];
            cleaner.clean(part.as_bytes(), [2, 3, 7, 80][random(4)], "");
        }
        cleaner.finish();
    }
}
