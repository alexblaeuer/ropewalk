//! The bar at the bottom that sends lines to many sessions. It shows who gets
//! them. Who that is gets decided in the workspace.

use std::cell::{Cell, RefCell};
use std::collections::BTreeSet;
use std::rc::Rc;

use gtk::prelude::*;
use gtk::{gdk, glib};
use ropewalk_core::broadcast::{Candidate, Choice, History, Lines, Targets, button_text};
use ropewalk_core::layout::PaneId;

use crate::bar_split::BarSplit;
use crate::shortcuts::{key_text, with_key};

const LINES_AT_FIRST: i32 = 4;
/// Space above and below the text, inside the box.
const MARGIN: i32 = 8;
const MARGIN_SIDE: i32 = 10;
/// The border of the box.
const BORDER: i32 = 1;
const TALLEST: i32 = 4000;

pub enum Request {
    /// The button or Ctrl+Enter.
    Send,
    Choose(Choice),
    /// The user has chosen a height, `None` for the usual one.
    Resized(Option<u32>),
    /// The keyboard should go back to the terminal.
    Leave,
}

/// The open sessions of one tab, to choose from.
#[derive(Clone, PartialEq, Eq)]
pub struct TabChoice {
    pub title: String,
    pub panes: Vec<Candidate>,
}

pub struct CommandBar {
    /// Hidden at first.
    pub root: gtk::Box,
    split: RefCell<Option<BarSplit>>,
    grip: gtk::Box,
    scrolled: gtk::ScrolledWindow,
    text: gtk::TextView,
    /// Shown while the box is empty.
    help: gtk::Label,
    button: gtk::Button,
    target_menu: gtk::MenuButton,
    target_name: gtk::Label,
    not_connected: gtk::Label,
    list: gtk::Box,
    history: RefCell<History>,
    /// Height of the text box. `None` for the usual one.
    height: Cell<Option<i32>>,
    choice: RefCell<Choice>,
    tabs: RefCell<Vec<TabChoice>>,
    targets: RefCell<Targets>,
    callback: Box<dyn Fn(Request)>,
}

/// The most important keys, first the one that is needed most.
fn help_text() -> String {
    format!(
        "{} to send, {} for a space, {} and {} for the command history",
        key_text("<Control>Return"),
        key_text("<Control>space"),
        key_text("<Alt>Up"),
        key_text("<Alt>Down"),
    )
}

impl CommandBar {
    pub fn new(callback: impl Fn(Request) + 'static) -> Rc<Self> {
        let grip = gtk::Box::builder()
            .focusable(true)
            .accessible_role(gtk::AccessibleRole::Separator)
            .tooltip_text("Drag to change the height. Double-click for the usual height.")
            .css_classes(["grip"])
            .build();
        grip.set_cursor_from_name(Some("ns-resize"));
        grip.update_property(&[gtk::accessible::Property::Label(
            "Height of the command bar",
        )]);
        let handle = gtk::Box::builder()
            .halign(gtk::Align::Center)
            .valign(gtk::Align::Center)
            .hexpand(true)
            .css_classes(["handle"])
            .build();
        grip.append(&handle);

        let dot = gtk::Box::builder()
            .valign(gtk::Align::Center)
            .css_classes(["receives-dot"])
            .build();
        let target_name = gtk::Label::new(None);
        let content = gtk::Box::builder().spacing(4).build();
        content.append(&target_name);
        content.append(&gtk::Image::from_icon_name("pan-down-symbolic"));
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let popover = gtk::Popover::builder()
            .child(
                &gtk::ScrolledWindow::builder()
                    .child(&list)
                    .hscrollbar_policy(gtk::PolicyType::Never)
                    .propagate_natural_height(true)
                    .max_content_height(360)
                    .build(),
            )
            .build();
        let target_menu = gtk::MenuButton::builder()
            .child(&content)
            .popover(&popover)
            .direction(gtk::ArrowType::Up)
            .tooltip_text("Choose which sessions receive the text")
            .css_classes(["flat"])
            .build();
        let not_connected = gtk::Label::builder()
            .xalign(0.0)
            .hexpand(true)
            .ellipsize(gtk::pango::EllipsizeMode::End)
            .css_classes(["secondary"])
            .build();
        let button = gtk::Button::builder()
            .focus_on_click(false)
            .css_classes(["send"])
            .build();
        let row = gtk::Box::builder()
            .spacing(8)
            .css_classes(["controls"])
            .build();
        row.append(&dot);
        row.append(&gtk::Label::new(Some("Send to")));
        row.append(&target_menu);
        row.append(&not_connected);
        row.append(&button);

        let text = gtk::TextView::builder()
            .monospace(true)
            .accepts_tab(false)
            .wrap_mode(gtk::WrapMode::WordChar)
            .input_hints(gtk::InputHints::NO_SPELLCHECK | gtk::InputHints::PRIVATE)
            .top_margin(MARGIN)
            .bottom_margin(MARGIN)
            .left_margin(MARGIN_SIDE)
            .right_margin(MARGIN_SIDE)
            .build();
        text.buffer().set_enable_undo(false);
        let help_text = help_text();
        text.update_property(&[
            gtk::accessible::Property::Label("Lines to send"),
            gtk::accessible::Property::Placeholder(&help_text),
        ]);
        let scrolled = gtk::ScrolledWindow::builder()
            .child(&text)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .vexpand(true)
            .css_classes(["lines"])
            .build();
        // Lies on top of the box and is never part of the text. Screen readers
        // get it from the box.
        let help = gtk::Label::builder()
            .label(&help_text)
            .accessible_role(gtk::AccessibleRole::Presentation)
            .can_target(false)
            .halign(gtk::Align::Start)
            .valign(gtk::Align::Start)
            .xalign(0.0)
            .wrap(true)
            .margin_top(MARGIN + BORDER)
            .margin_start(MARGIN_SIDE + BORDER)
            .margin_end(MARGIN_SIDE + BORDER)
            .css_classes(["help", "secondary"])
            .build();
        // With little height, what does not fit is cut off.
        let lines = gtk::Overlay::builder()
            .child(&scrolled)
            .overflow(gtk::Overflow::Hidden)
            .build();
        lines.add_overlay(&help);
        let root = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .visible(false)
            .css_classes(["command-bar"])
            .build();
        root.append(&grip);
        root.append(&row);
        root.append(&lines);

        let bar = Rc::new(Self {
            root,
            split: RefCell::default(),
            grip,
            scrolled,
            text,
            help,
            button,
            target_menu,
            target_name,
            not_connected,
            list,
            history: RefCell::default(),
            height: Cell::default(),
            choice: RefCell::default(),
            tabs: RefCell::default(),
            targets: RefCell::default(),
            callback: Box::new(callback),
        });
        bar.connect_text();
        bar.connect_grip();
        let weak = Rc::downgrade(&bar);
        bar.button.connect_clicked(move |_| {
            if let Some(bar) = weak.upgrade() {
                (bar.callback)(Request::Send);
            }
        });
        let weak = Rc::downgrade(&bar);
        popover.connect_show(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.fill_list();
            }
        });
        bar.show_button();
        bar
    }

    /// The bar and the sessions above it.
    pub fn below(self: &Rc<Self>, sessions: &impl IsA<gtk::Widget>) -> BarSplit {
        let split = BarSplit::new(sessions, &self.root);
        self.split.replace(Some(split.clone()));
        let weak = Rc::downgrade(self);
        // The size of the font is known only from here on.
        self.root.connect_map(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.apply_height();
            }
        });
        split
    }

    // Text

    pub fn lines(&self) -> Lines {
        let buffer = self.text.buffer();
        let (start, end) = buffer.bounds();
        Lines::new(&buffer.text(&start, &end, false))
    }

    fn set_text(&self, text: &str) {
        let buffer = self.text.buffer();
        buffer.set_text(text);
        buffer.place_cursor(&buffer.end_iter());
        self.text.scroll_mark_onscreen(&buffer.get_insert());
    }

    /// Clears the box and remembers what was sent.
    pub fn sent(&self, lines: Lines) {
        self.history.borrow_mut().add(lines);
        self.set_text("");
    }

    pub fn focus(&self) {
        self.text.grab_focus();
    }

    pub fn has_focus(&self) -> bool {
        let focus = self.root.root().and_then(|root| root.focus());
        focus.is_some_and(|focus| focus.is_ancestor(&self.root))
    }

    fn connect_text(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.text.buffer().connect_changed(move |_| {
            if let Some(bar) = weak.upgrade() {
                bar.help.set_visible(bar.text.buffer().char_count() == 0);
                bar.show_button();
            }
        });
        // An input method shows its text before it is in the box.
        let weak = Rc::downgrade(self);
        self.text.connect_preedit_changed(move |_, text| {
            if let Some(bar) = weak.upgrade() {
                let empty = text.is_empty() && bar.text.buffer().char_count() == 0;
                bar.help.set_visible(empty);
            }
        });
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, modifiers| {
            use gdk::ModifierType as M;
            let Some(bar) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let held = modifiers & (M::SHIFT_MASK | M::CONTROL_MASK | M::ALT_MASK);
            match key {
                gdk::Key::Return | gdk::Key::KP_Enter if held == M::CONTROL_MASK => {
                    (bar.callback)(Request::Send);
                }
                gdk::Key::Up if held == M::ALT_MASK => {
                    let buffer = bar.text.buffer();
                    let (start, end) = buffer.bounds();
                    let current = buffer.text(&start, &end, false);
                    let mut history = bar.history.borrow_mut();
                    if let Some(text) = history.older(&current) {
                        bar.set_text(text);
                    }
                }
                gdk::Key::Down if held == M::ALT_MASK => {
                    let next = bar.history.borrow_mut().newer();
                    if let Some(text) = next {
                        bar.set_text(&text);
                    }
                }
                gdk::Key::Escape if held.is_empty() => (bar.callback)(Request::Leave),
                _ => return glib::Propagation::Proceed,
            }
            glib::Propagation::Stop
        });
        self.text.add_controller(keys);
    }

    // Targets

    pub fn show_targets(self: &Rc<Self>, choice: &Choice, tabs: Vec<TabChoice>, targets: Targets) {
        // Ticking a session needs no new list, which would take the keyboard.
        let kind = std::mem::discriminant::<Choice>;
        let changed = kind(&self.choice.borrow()) != kind(choice) || *self.tabs.borrow() != tabs;
        self.choice.replace(choice.clone());
        self.tabs.replace(tabs);
        self.target_name.set_label(match choice {
            Choice::Tab => "Panes in this tab",
            Choice::All => "All sessions",
            Choice::Chosen(_) => "Chosen sessions",
        });
        let skipped: Vec<_> = targets.skipped.iter().map(|t| t.name.as_str()).collect();
        self.not_connected.set_label(&match skipped.len() {
            0 => String::new(),
            count => format!("{count} not connected"),
        });
        self.not_connected
            .set_tooltip_text((!skipped.is_empty()).then(|| skipped.join("\n")).as_deref());
        self.targets.replace(targets);
        self.show_button();
        if changed && self.target_menu.is_active() {
            // Later, because one of the buttons in the list may have caused this.
            let weak = Rc::downgrade(self);
            glib::idle_add_local_once(move || {
                if let Some(bar) = weak.upgrade() {
                    bar.fill_list();
                }
            });
        }
    }

    /// What the button promises to reach.
    pub fn targets(&self) -> Targets {
        self.targets.borrow().clone()
    }

    fn show_button(&self) {
        let count = self.targets.borrow().receiving.len();
        self.button.set_label(&button_text(&self.lines(), count));
        self.button.set_sensitive(count > 0);
        let help = if count > 0 {
            with_key("Send to the marked panes", "<Control>Return")
        } else {
            "No connected session is chosen to receive this".to_owned()
        };
        self.button.set_tooltip_text(Some(&help));
    }

    fn choose(&self, choice: Choice) {
        if *self.choice.borrow() != choice {
            (self.callback)(Request::Choose(choice));
        }
    }

    fn fill_list(self: &Rc<Self>) {
        while let Some(child) = self.list.first_child() {
            self.list.remove(&child);
        }
        let choice = self.choice.borrow().clone();
        let all = gtk::CheckButton::with_label("All sessions");
        let tab = gtk::CheckButton::with_label("Panes in this tab");
        let chosen = gtk::CheckButton::with_label("Chosen sessions");
        tab.set_tooltip_text(Some("The sessions in the tab that is shown"));
        all.set_tooltip_text(Some("The sessions in all tabs"));
        chosen.set_tooltip_text(Some("Only the sessions that you tick here"));
        // The arrow keys choose each one they pass, and choosing sessions starts
        // with the current targets. So "all" must not come in between.
        for button in [&tab, &chosen, &all] {
            self.list.append(button);
        }
        all.set_group(Some(&tab));
        chosen.set_group(Some(&tab));
        match &choice {
            Choice::Tab => tab.set_active(true),
            Choice::All => all.set_active(true),
            Choice::Chosen(_) => chosen.set_active(true),
        }
        type Make = fn(&CommandBar) -> Choice;
        let makes: [(&gtk::CheckButton, Make); 3] = [
            (&tab, |_| Choice::Tab),
            (&all, |_| Choice::All),
            // Starts with those that are targets now.
            (&chosen, |bar| Choice::Chosen(bar.targets.borrow().panes())),
        ];
        for (button, make) in makes {
            let weak = Rc::downgrade(self);
            button.connect_toggled(move |button| {
                if let (true, Some(bar)) = (button.is_active(), weak.upgrade()) {
                    let choice = make(&bar);
                    bar.choose(choice);
                }
            });
        }
        if let Choice::Chosen(panes) = &choice {
            self.fill_sessions(panes, &chosen);
        }
        match &choice {
            Choice::Tab => tab.grab_focus(),
            Choice::All => all.grab_focus(),
            Choice::Chosen(_) => chosen.grab_focus(),
        };
    }

    fn fill_sessions(self: &Rc<Self>, chosen: &BTreeSet<PaneId>, below: &gtk::CheckButton) {
        let sessions = gtk::Box::new(gtk::Orientation::Vertical, 2);
        for tab in &*self.tabs.borrow() {
            let title = gtk::Label::builder()
                .label(&tab.title)
                .xalign(0.0)
                .margin_top(6)
                .margin_start(24)
                .css_classes(["secondary"])
                .build();
            sessions.append(&title);
            for candidate in &tab.panes {
                let label = if candidate.connected {
                    candidate.name.clone()
                } else {
                    format!("{} (not connected)", candidate.name)
                };
                let button = gtk::CheckButton::builder()
                    .label(label)
                    .active(chosen.contains(&candidate.pane))
                    .tooltip_text("Tick to send to this session")
                    .margin_start(24)
                    .build();
                let (weak, pane) = (Rc::downgrade(self), candidate.pane);
                button.connect_toggled(move |button| {
                    let Some(bar) = weak.upgrade() else { return };
                    let Choice::Chosen(mut panes) = bar.choice.borrow().clone() else {
                        return;
                    };
                    if button.is_active() {
                        panes.insert(pane);
                    } else {
                        panes.remove(&pane);
                    }
                    bar.choose(Choice::Chosen(panes));
                });
                sessions.append(&button);
            }
        }
        self.list.insert_child_after(&sessions, Some(below));
    }

    // Height

    /// Restores a height from an earlier run.
    pub fn set_height(&self, height: Option<u32>) {
        let limit = |height| i32::try_from(height).unwrap_or(TALLEST).min(TALLEST);
        self.height.set(height.map(limit));
        self.apply_height();
    }

    fn line_height(&self) -> i32 {
        let layout = self.text.create_pango_layout(Some("X"));
        layout.pixel_size().1.max(1)
    }

    fn smallest(&self) -> i32 {
        self.scrolled.measure(gtk::Orientation::Vertical, -1).0
    }

    fn apply_height(&self) {
        let around = 2 * (MARGIN + BORDER);
        self.scrolled
            .set_min_content_height(self.line_height() + 2 * MARGIN);
        let usual = LINES_AT_FIRST * self.line_height() + around;
        let height = self.height.get().unwrap_or(usual);
        if let Some(split) = &*self.split.borrow() {
            split.set_extra(height - self.smallest());
        }
    }

    fn resize(&self, height: Option<i32>) {
        let height = height.map(|height| height.clamp(self.smallest(), TALLEST));
        self.height.set(height);
        self.apply_height();
        (self.callback)(Request::Resized(height.map(i32::unsigned_abs)));
    }

    fn connect_grip(self: &Rc<Self>) {
        let drag = gtk::GestureDrag::new();
        // Pointer and height at the start. The grip moves along with the
        // pointer, so places are measured in the window.
        let start: Rc<Cell<Option<(f64, i32)>>> = Rc::default();
        let in_window = |bar: &Self, y: f64| {
            let root = bar.grip.root()?;
            let point = gtk::graphene::Point::new(0.0, y as f32);
            Some(f64::from(bar.grip.compute_point(&root, &point)?.y()))
        };
        let (weak, begin) = (Rc::downgrade(self), start.clone());
        drag.connect_drag_begin(move |_, _, y| {
            if let Some(bar) = weak.upgrade() {
                let place = in_window(&bar, y);
                begin.set(place.map(|place| (place, bar.scrolled.height())));
            }
        });
        let weak = Rc::downgrade(self);
        drag.connect_drag_update(move |drag, _, offset| {
            let (Some(bar), Some((place, height)), Some((_, y))) =
                (weak.upgrade(), start.get(), drag.start_point())
            else {
                return;
            };
            if let Some(now) = in_window(&bar, y + offset)
                && (now - place).abs() >= 1.0
            {
                bar.resize(Some(height + (place - now).round() as i32));
            }
        });
        self.grip.add_controller(drag);

        let click = gtk::GestureClick::new();
        let weak = Rc::downgrade(self);
        click.connect_pressed(move |_, presses, _, _| {
            if let (2, Some(bar)) = (presses, weak.upgrade()) {
                bar.resize(None);
            }
        });
        self.grip.add_controller(click);

        let keys = gtk::EventControllerKey::new();
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            let Some(bar) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            let step = match key {
                gdk::Key::Up => bar.line_height(),
                gdk::Key::Down => -bar.line_height(),
                _ => return glib::Propagation::Proceed,
            };
            bar.resize(Some(bar.scrolled.height() + step));
            glib::Propagation::Stop
        });
        self.grip.add_controller(keys);
    }
}
