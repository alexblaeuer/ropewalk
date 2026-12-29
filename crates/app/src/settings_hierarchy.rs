//! The window that shows all settings of one entry: the value that applies, where
//! it comes from, and on request every level that could set it. It changes
//! nothing.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gdk, pango};
use ropewalk_core::chain::{Chain, Role};
use ropewalk_core::rows::RowId;
use ropewalk_core::settings::{Field, Highlight, Jump, Label, Login, Settings};

use crate::safe::Safe;
use crate::{help, icons, style, words};

const WIDTH: i32 = 660;
const HEIGHT: i32 = 600;
const NAME_WIDTH: i32 = 140;
const LEVEL_WIDTH: i32 = 200;
/// Indentation for each level, up to a limit.
const STEP: i32 = 14;
const MAX_STEPS: usize = 8;

/// Whether an entry inherits itself as jump host. Then it connects directly.
fn is_own_jump(chain: &Chain, settings: &Settings) -> bool {
    let host = settings.jump.and_then(Jump::host);
    let own = chain.levels().last().and_then(|level| level.id.local());
    host.is_some() && host == own && !chain.is_own(Field::Jump)
}

/// In words, the value that applies.
pub fn value(chain: &Chain, field: Field, safe: &Safe) -> String {
    let settings = chain.applied(field).cloned().unwrap_or_default();
    if field == Field::Jump && is_own_jump(chain, &settings) {
        return "none, is the jump host itself".into();
    }
    words::setting_or_default(field, settings, &safe.library.tree(), safe)
}

/// "set here", "from Production" or "not set".
pub fn origin(chain: &Chain, field: Field) -> String {
    match chain.origin(field) {
        None => "not set".into(),
        Some(_) if chain.is_own(field) => "set here".into(),
        Some(at) => format!("from {}", chain.clear_name(at)),
    }
}

/// The same at the start of a line. Names stay as they are.
fn capitalized(field: Field, settings: &Settings, word: String) -> String {
    let is_phrase = match field {
        Field::Algorithms | Field::Logging | Field::Commands => true,
        Field::Login => matches!(settings.login, None | Some(Login::Ask { user: None })),
        Field::Jump => settings.jump.and_then(Jump::host).is_none(),
        Field::Label => matches!(settings.label, None | Some(Label::None)),
        Field::Highlight => settings.highlight.and_then(Highlight::set).is_none(),
        Field::Colors => false,
    };
    let mut letters = word.chars();
    match letters.next().filter(|_| is_phrase) {
        Some(first) => first.to_uppercase().chain(letters).collect(),
        None => word,
    }
}

fn icon(draw: impl Fn(&gtk::DrawingArea)) -> gtk::DrawingArea {
    let icon = gtk::DrawingArea::new();
    icons::prepare(&icon);
    draw(&icon);
    icon
}

fn text(content: &str) -> gtk::Label {
    let label = gtk::Label::builder()
        .label(content)
        .xalign(0.0)
        .ellipsize(pango::EllipsizeMode::End)
        .build();
    help::show_if_cut(&label);
    label
}

/// A row with a value.
struct Line {
    row: gtk::ListBoxRow,
    value: gtk::Label,
    field: Field,
    /// The place of the level that has the value. `None` for what applies.
    level: Option<usize>,
    /// What screen readers say before and after the value.
    name: String,
    remark: String,
}

struct Values {
    chain: Chain,
    safe: Rc<Safe>,
    /// The lines that depend on whether the vault is open.
    logins: RefCell<Vec<Line>>,
}

impl Values {
    fn word(&self, field: Field, level: Option<usize>) -> String {
        let (settings, word) = match level {
            Some(at) => {
                let own = &self.chain.levels()[at].own;
                let tree = self.safe.library.tree();
                (Some(own), words::setting(field, own, &tree, &self.safe))
            }
            None => (
                self.chain.applied(field),
                value(&self.chain, field, &self.safe),
            ),
        };
        let settings = settings.cloned().unwrap_or_default();
        if level.is_none() && field == Field::Jump && is_own_jump(&self.chain, &settings) {
            return capitalized(field, &Settings::default(), word);
        }
        capitalized(field, &settings, word)
    }

    /// Also tells screen readers what the row shows.
    fn show(&self, line: &Line) {
        let word = self.word(line.field, line.level);
        line.value.set_label(&word);
        let spoken = format!("{}: {word}, {}", line.name, line.remark);
        line.row
            .update_property(&[gtk::accessible::Property::Label(&spoken)]);
    }

    fn add(&self, line: Line) {
        self.show(&line);
        if line.field == Field::Login {
            self.logins.borrow_mut().push(line);
        }
    }

    fn refresh(&self) {
        for line in &*self.logins.borrow() {
            self.show(line);
        }
    }
}

/// Where a value comes from that is set nowhere.
fn default_name(field: Field) -> &'static str {
    match field {
        Field::Colors => "App settings",
        _ => "Default",
    }
}

/// The rows below a setting: every level, and the default if it applies.
fn level_rows(values: &Values, field: Field) -> Vec<gtk::ListBoxRow> {
    let chain = &values.chain;
    let mut rows = Vec::new();
    if chain.origin(field).is_none() {
        let icon = icon(icons::draw_sliders);
        let (row, value) = level_row(&icon, default_name(field), Role::Applies);
        rows.push(row.clone());
        values.add(Line {
            row,
            value,
            field,
            level: None,
            name: default_name(field).into(),
            remark: "applies".into(),
        });
    }
    let tree = values.safe.library.tree();
    for (at, level) in chain.levels().iter().enumerate() {
        let icon = icon(|area| match &level.id {
            RowId::Section(_) => icons::draw_server(area),
            RowId::Group(_) => icons::draw_folder(area),
            RowId::Local(id) if tree.is_folder(*id) => icons::draw_folder(area),
            RowId::Local(_) | RowId::Device(_) => icons::draw_monitor(area, false),
        });
        icon.set_margin_start(STEP * at.min(MAX_STEPS) as i32);
        let role = chain.role(field, at);
        let (row, value) = level_row(&icon, &level.name, role);
        rows.push(row.clone());
        let remark = match role {
            Role::NotSet => {
                let spoken = format!("{}: not set", level.name);
                row.update_property(&[gtk::accessible::Property::Label(&spoken)]);
                continue;
            }
            Role::Overridden => "overridden",
            Role::Applies => "applies",
        };
        values.add(Line {
            row,
            value,
            field,
            level: Some(at),
            name: level.name.clone(),
            remark: remark.into(),
        });
    }
    rows
}

/// A row for one level, and the label for its value.
fn level_row(icon: &gtk::DrawingArea, name: &str, role: Role) -> (gtk::ListBoxRow, gtk::Label) {
    let start = gtk::Box::builder()
        .spacing(6)
        .width_request(LEVEL_WIDTH)
        .build();
    start.append(icon);
    start.append(&text(name));
    let value = text("not set");
    value.set_hexpand(true);
    let (remark, class) = match role {
        Role::NotSet => ("", "secondary"),
        Role::Overridden => ("overridden", "overridden"),
        Role::Applies => ("✓ applies", "applies"),
    };
    if role == Role::Overridden {
        let attributes = pango::AttrList::new();
        attributes.insert(pango::AttrInt::new_strikethrough(true));
        value.set_attributes(Some(&attributes));
    }
    let content = gtk::Box::builder().spacing(12).build();
    content.append(&start);
    content.append(&value);
    content.append(&gtk::Label::new(Some(remark)));
    let row = gtk::ListBoxRow::builder()
        .child(&content)
        .activatable(false)
        .visible(false)
        .css_classes(["level", class])
        .build();
    (row, value)
}

/// A label looks as in the header of a session.
fn chip(text: &gtk::Label, settings: Option<&Settings>) {
    if let Some(Label::Shown { color, .. }) = settings.and_then(|s| s.label.as_ref()) {
        text.add_css_class("label-chip");
        text.set_valign(gtk::Align::Center);
        style::set_label_color(text, *color);
    }
}

/// `sessions` says what is open, if anything. `go` selects a level in the tree.
pub fn new(
    safe: &Rc<Safe>,
    chain: Chain,
    sessions: Option<&str>,
    edit: impl Fn() + 'static,
    go: impl Fn(&RowId) + 'static,
) -> adw::Dialog {
    let name = chain.levels().last().map_or("", |level| &level.name);
    let title = format!("Settings hierarchy of {name}");
    let around = match chain.levels().len() {
        0 | 1 => String::new(),
        count => chain.path(count - 2),
    };
    let edit_button = gtk::Button::with_label("Edit");
    let header = adw::HeaderBar::builder()
        .title_widget(&adw::WindowTitle::new(&title, &around))
        .build();
    header.pack_start(&edit_button);
    let list = gtk::ListBox::builder()
        .selection_mode(gtk::SelectionMode::None)
        .css_classes(["boxed-list", "settings-hierarchy"])
        .overflow(gtk::Overflow::Hidden)
        .build();
    list.update_property(&[gtk::accessible::Property::Label(&title)]);
    let page = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(14)
        .margin_top(20)
        .margin_bottom(20)
        .margin_start(24)
        .margin_end(24)
        .build();
    page.append(&list);
    if let Some(sessions) = sessions {
        let note = gtk::Label::builder()
            .label(format!(
                "{sessions} Changes to label, colors and highlighting apply at once, all others \
                 at the next connect."
            ))
            .xalign(0.0)
            .wrap(true)
            .css_classes(["secondary", "small"])
            .build();
        page.append(&note);
    }
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&page)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .vexpand(true)
        .css_classes(["config-page"])
        .build();
    let view = adw::ToolbarView::builder().content(&scrolled).build();
    view.add_top_bar(&header);
    let dialog = adw::Dialog::builder()
        .title(&title)
        .child(&view)
        .content_width(WIDTH)
        .content_height(HEIGHT)
        .build();

    let weak = dialog.downgrade();
    edit_button.connect_clicked(move |_| {
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
        edit();
    });
    let values = Rc::new(Values {
        chain,
        safe: safe.clone(),
        logins: RefCell::default(),
    });
    let go = Rc::new(go);
    let mut toggles = Vec::new();
    for field in Field::ALL {
        toggles.push(add_setting(&list, &values, field, &dialog, &go));
    }
    list.connect_row_activated(move |_, row| {
        if let Some((_, toggle)) = toggles.iter().find(|(setting, _)| setting == row) {
            toggle();
        }
    });
    // The window keeps the values until it is closed.
    let weak = Rc::downgrade(&values);
    safe.on_change(move || {
        let values = weak.upgrade();
        if let Some(values) = &values {
            values.refresh();
        }
        values.is_some()
    });
    let kept = Cell::new(Some(values));
    dialog.connect_closed(move |_| drop(kept.take()));
    dialog
}

type Toggle = (gtk::ListBoxRow, Box<dyn Fn()>);

/// Adds a setting and its levels, which are hidden at first. Returns the row and
/// what a click on it does.
fn add_setting(
    list: &gtk::ListBox,
    values: &Rc<Values>,
    field: Field,
    dialog: &adw::Dialog,
    go: &Rc<impl Fn(&RowId) + 'static>,
) -> Toggle {
    let chain = &values.chain;
    let arrow = gtk::Image::from_icon_name("pan-end-symbolic");
    let name = gtk::Label::builder()
        .label(words::field(field))
        .xalign(0.0)
        .width_request(NAME_WIDTH)
        .css_classes(["name"])
        .build();
    let value = text("");
    if field == Field::Label {
        chip(&value, chain.applied(field));
    }
    // A box, because a short label does not fill the space.
    let middle = gtk::Box::builder().hexpand(true).build();
    middle.append(&value);
    let content = gtk::Box::builder().spacing(12).build();
    content.append(&arrow);
    content.append(&name);
    content.append(&middle);
    content.append(&origin_widget(chain, field, dialog, go));
    let row = gtk::ListBoxRow::builder()
        .child(&content)
        .css_classes(["setting"])
        .build();
    values.add(Line {
        row: row.clone(),
        value,
        field,
        level: None,
        name: words::field(field).into(),
        remark: match chain.origin(field) {
            None => format!("not set, {}", default_name(field).to_lowercase()),
            Some(_) => origin(chain, field),
        },
    });
    row.update_state(&[gtk::accessible::State::Expanded(Some(false))]);
    list.append(&row);
    let levels = level_rows(values, field);
    for level in &levels {
        list.append(level);
    }

    let set_open = {
        let row = row.clone();
        move |open: bool| {
            for level in &levels {
                level.set_visible(open);
            }
            arrow.set_icon_name(Some(if open {
                "pan-down-symbolic"
            } else {
                "pan-end-symbolic"
            }));
            row.update_state(&[gtk::accessible::State::Expanded(Some(open))]);
        }
    };
    let is_open = Rc::new(Cell::new(false));
    let set_open = Rc::new(set_open);
    // As in the tree: Right opens, Left closes.
    let keys = gtk::EventControllerKey::new();
    let (open_now, change) = (is_open.clone(), Rc::downgrade(&set_open));
    keys.connect_key_pressed(move |_, key, _, _| {
        let open = match key {
            gdk::Key::Right => true,
            gdk::Key::Left => false,
            _ => return gtk::glib::Propagation::Proceed,
        };
        if let Some(change) = change.upgrade() {
            open_now.set(open);
            change(open);
        }
        gtk::glib::Propagation::Stop
    });
    row.add_controller(keys);
    let toggle = move || {
        is_open.set(!is_open.get());
        set_open(is_open.get());
    };
    (row, Box::new(toggle))
}

/// Where the value comes from. Something above can be clicked.
fn origin_widget(
    chain: &Chain,
    field: Field,
    dialog: &adw::Dialog,
    go: &Rc<impl Fn(&RowId) + 'static>,
) -> gtk::Widget {
    let at = match chain.origin(field) {
        None => {
            let text = format!("– Not set ({})", default_name(field).to_lowercase());
            let label = gtk::Label::new(Some(&text));
            label.add_css_class("secondary");
            return label.upcast();
        }
        Some(_) if chain.is_own(field) => {
            let label = gtk::Label::new(Some("● Set here"));
            label.add_css_class("own");
            return label.upcast();
        }
        Some(at) => at,
    };
    let name = chain.clear_name(at);
    let label = gtk::Label::builder()
        .label(&name)
        .ellipsize(pango::EllipsizeMode::Middle)
        .max_width_chars(28)
        .css_classes(["origin-name"])
        .build();
    let content = gtk::Box::builder().spacing(4).build();
    content.append(&gtk::Label::new(Some("↑")));
    content.append(&label);
    let button = gtk::Button::builder()
        .child(&content)
        .tooltip_text(format!("Select {} in the tree", chain.path(at)))
        .valign(gtk::Align::Center)
        .css_classes(["flat", "origin"])
        .build();
    let spoken = format!("Select {name} in the tree");
    button.update_property(&[gtk::accessible::Property::Label(&spoken)]);
    let (weak, go, id) = (
        dialog.downgrade(),
        go.clone(),
        chain.levels()[at].id.clone(),
    );
    button.connect_clicked(move |_| {
        if let Some(dialog) = weak.upgrade() {
            dialog.close();
        }
        go(&id);
    });
    button.upcast()
}
