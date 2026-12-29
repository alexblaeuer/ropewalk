//! The fields for the connection settings, the same in all edit dialogs.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use ropewalk_core::AddressError;
use ropewalk_core::algorithms::{Algorithms, Strength};
use ropewalk_core::inventory::Remote;
use ropewalk_core::reach::Reach;
use ropewalk_core::settings::{
    Commands, Field, Highlight, Jump, Label, LabelColor, Logging, Login, MAX_LABEL_CHARS, Origin,
    Scheme, Settings,
};
use ropewalk_core::tree::{Id, Tree, TreeError};

use crate::config_window::{
    ConfigWindow, Problem, choice_row, entry_row, group, switch_row, wide_row,
};
use crate::edit_dialog::{drop_down, note, text_of, text_view};
use crate::method_picker::MethodPicker;
use crate::pickers::{AgentPicker, CredentialPicker, OwnLogin};
use crate::safe::Safe;
use crate::{nearer, words};

pub const LEAVE_UNCHANGED: &str = "Leave unchanged";
const AT_NEXT_CONNECT: &str = "Applies the next time a session connects.";
const AT_ONCE: &str = "Applies at once, also in open sessions.";

// Places in the lists, counted from "From folder".
const FROM_FOLDER: u32 = 0;
const ASK: u32 = 1;
const AGENT: u32 = 2;
const CREDENTIAL: u32 = 3;
/// Not offered for templates and for several entries at once.
const OWN_LOGIN: u32 = 4;
const NO_COMMANDS: u32 = 1;
const COMMANDS: u32 = 2;
/// After one entry for each strength.
const OWN_METHODS: u32 = Strength::ALL.len() as u32 + 1;
const NO_LABEL: u32 = 1;
const OWN_LABEL: u32 = 2;

const NOT_SET: &str = "Not set";
/// A longer name would leave no room for the value.
const MAX_ORIGIN_CHARS: usize = 30;

const LOGGING: [(Logging, &str); 3] = [
    (Logging::Off, "Off"),
    (Logging::Plain, "Plain text"),
    (Logging::Raw, "Raw"),
];

/// The categories, in the order of the sidebar.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Category {
    Login,
    Connection,
    Logging,
    Appearance,
}

impl Category {
    const ALL: [Self; 4] = [
        Self::Login,
        Self::Connection,
        Self::Logging,
        Self::Appearance,
    ];

    fn of(field: Field) -> Self {
        match field {
            Field::Login => Self::Login,
            Field::Jump | Field::Algorithms | Field::Commands => Self::Connection,
            Field::Logging => Self::Logging,
            Field::Label | Field::Colors | Field::Highlight => Self::Appearance,
        }
    }

    fn name(self) -> &'static str {
        match self {
            Self::Login => "Login",
            Self::Connection => "Connection",
            Self::Logging => "Logging",
            Self::Appearance => "Appearance",
        }
    }

    fn icon(self) -> &'static str {
        match self {
            Self::Login => "dialog-password-symbolic",
            Self::Connection => "network-transmit-receive-symbolic",
            Self::Logging => "text-x-generic-symbolic",
            Self::Appearance => "applications-graphics-symbolic",
        }
    }
}

/// What the fields are for.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Purpose {
    /// One item, or `None` for a new one.
    Item(Option<Id>),
    Template,
    /// An inventory server, or one of its groups or devices.
    Inventory,
    /// Every list starts with "Leave unchanged".
    Several,
}

/// Where the values come from that are not set.
#[derive(Clone)]
pub enum Above {
    Folder(Option<Id>),
    /// An inventory server, or one of its groups or devices.
    Inventory(Inherited),
    /// Not known yet, or not the same for all.
    Unknown,
}

/// What a group or device on an inventory server inherits. Nothing for the
/// server itself.
#[derive(Clone, Default)]
pub struct Inherited {
    settings: Settings,
    /// The names of the groups or the server that the values come from.
    from: Vec<(Field, String)>,
}

impl Inherited {
    pub fn new(remote: &Remote, at: usize) -> Self {
        let from = |field| Some((field, remote.inherited_from(at, field)?));
        Self {
            settings: remote.inherited(at),
            from: Field::ALL.into_iter().filter_map(from).collect(),
        }
    }

    fn origin(&self, field: Field) -> Option<&str> {
        let mut from = self.from.iter();
        let found = from.find(|(other, _)| *other == field)?;
        Some(&found.1)
    }
}

pub struct SettingsFields {
    purpose: Purpose,
    /// Entries in each list before "From folder".
    before: u32,
    tree: Arc<Tree>,
    safe: Rc<Safe>,
    /// The row with the list of each setting.
    rows: Vec<(Field, adw::ActionRow)>,
    /// How many connections each setting affects, in words. Empty if there are
    /// none below.
    affects: RefCell<Vec<(Field, String)>>,
    /// The place of the first category in the window.
    first: Cell<usize>,
    login: gtk::DropDown,
    user: adw::EntryRow,
    credential: Rc<CredentialPicker>,
    credential_row: adw::ActionRow,
    own_login: Rc<OwnLogin>,
    agent_key: Rc<AgentPicker>,
    /// What the list of jump hosts contains after "From folder".
    jumps: RefCell<Vec<Jump>>,
    jump: gtk::DropDown,
    algorithms: gtk::DropDown,
    methods: Rc<MethodPicker>,
    methods_row: adw::PreferencesRow,
    methods_note: gtk::Label,
    commands: gtk::DropDown,
    lines: gtk::TextView,
    lines_row: adw::PreferencesRow,
    lines_note: gtk::Label,
    /// Only there for lines from an import that were not confirmed yet.
    lines_on: adw::SwitchRow,
    imported_lines: Cell<bool>,
    logging: gtk::DropDown,
    log_note: gtk::Label,
    label: gtk::DropDown,
    label_text: adw::EntryRow,
    label_color: gtk::DropDown,
    label_color_row: adw::ActionRow,
    colors: gtk::DropDown,
    /// What the list of highlight sets contains after "From folder".
    highlights: RefCell<Vec<Highlight>>,
    highlight: gtk::DropDown,
    changed: Box<dyn Fn()>,
}

impl SettingsFields {
    /// `changed` is called after each change. It should call `refresh`.
    pub fn new(
        tree: &Arc<Tree>,
        safe: &Rc<Safe>,
        purpose: Purpose,
        settings: &Settings,
        changed: impl Fn() + 'static,
    ) -> Rc<Self> {
        let several = purpose == Purpose::Several;
        let list = |choices: &[&str]| {
            let mut texts = Vec::new();
            if several {
                texts.push(LEAVE_UNCHANGED);
            }
            texts.push("From folder");
            texts.extend(choices);
            drop_down(&texts)
        };
        let own = match purpose {
            Purpose::Item(id) => id,
            Purpose::Template | Purpose::Inventory | Purpose::Several => None,
        };
        let (jumps, jump_names) = jumps(tree, own);
        let (highlights, highlight_names) = highlights(safe);
        let refs = |names: &[String]| {
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            list(&names)
        };
        let notify = |weak: &Weak<Self>| {
            let weak = weak.clone();
            move || {
                if let Some(fields) = weak.upgrade() {
                    (fields.changed)();
                }
            }
        };
        let login = {
            let mut names = vec!["Ask at each connect", "SSH agent", "Saved credential"];
            if matches!(purpose, Purpose::Item(_) | Purpose::Inventory) {
                names.push("Own login");
            }
            list(&names)
        };
        let algorithms = {
            let mut names = Strength::ALL.map(words::weakest_allowed).to_vec();
            names.push("Own selection");
            list(&names)
        };
        let (jump, highlight) = (refs(&jump_names), refs(&highlight_names));
        let commands = list(&["None", "These lines"]);
        let logging = list(&LOGGING.map(|(_, name)| name));
        let label = list(&["None", "Own label"]);
        let colors = list(&Scheme::ALL.map(words::scheme));
        let rows = [
            (Field::Login, "Method", &login),
            (Field::Jump, "Jump host", &jump),
            (Field::Algorithms, "Algorithms", &algorithms),
            (Field::Commands, "Commands", &commands),
            (Field::Logging, "Logging", &logging),
            (Field::Label, "Label", &label),
            (Field::Colors, "Colors", &colors),
            (Field::Highlight, "Highlighting", &highlight),
        ];
        let rows = rows.map(|(field, title, list)| (field, choice_row(title, "", list)));

        let lines = text_view("");
        lines.set_monospace(true);
        lines.update_property(&[gtk::accessible::Property::Label("Commands after login")]);
        let lines_view = gtk::ScrolledWindow::builder()
            .child(&lines)
            .min_content_height(96)
            .max_content_height(96)
            .build();
        let label_text = entry_row("Text of the label, for example PRODUCTION", "");
        if let Some(text) = label_text.delegate().and_downcast::<gtk::Text>() {
            text.set_max_length(MAX_LABEL_CHARS as i32);
        }
        let label_color = drop_down(&LabelColor::ALL.map(words::label_color));
        let fields = Rc::new_cyclic(|weak: &Weak<Self>| {
            let chosen = match &settings.login {
                Some(Login::Credential { id }) => Some(*id),
                _ => None,
            };
            let credential = CredentialPicker::new(safe, chosen, notify(weak));
            let methods = MethodPicker::new(notify(weak));
            methods.root.add_css_class("in-row");
            Self {
                purpose,
                before: several.into(),
                tree: tree.clone(),
                safe: safe.clone(),
                rows: rows.into(),
                affects: RefCell::default(),
                first: Cell::default(),
                login,
                user: entry_row("User name", ""),
                credential_row: credential.row(),
                credential,
                own_login: OwnLogin::new(safe, notify(weak)),
                agent_key: AgentPicker::new(None),
                jump,
                jumps: RefCell::new(jumps),
                algorithms,
                methods_row: wide_row(&methods.root),
                methods,
                methods_note: note(words::WEAK_IS_RISKY),
                commands,
                lines_row: wide_row(&lines_view),
                lines,
                lines_note: note(words::COMMANDS_ARE_READABLE),
                imported_lines: Cell::default(),
                lines_on: switch_row(
                    "Send these imported lines",
                    "They come from an import and run on the server.",
                    true,
                ),
                logging,
                log_note: note(words::LOGS_ARE_PRIVATE),
                label,
                label_text,
                label_color_row: choice_row("Color of the label", "", &label_color),
                label_color,
                colors,
                highlight,
                highlights: RefCell::new(highlights),
                changed: Box::new(changed),
            }
        });
        if !several {
            fields.fill(settings);
        }
        fields.follow_changes();
        fields
    }

    fn row(&self, field: Field) -> &gtk::Widget {
        let mut rows = self.rows.iter();
        // Each field has a row.
        let row = rows.find(|(other, _)| *other == field);
        row.map_or(self.user.upcast_ref(), |(_, row)| row.upcast_ref())
    }

    /// For a folder, group or server: says for each setting how many
    /// connections use it. `one` is a connection or a device. Before `refresh`.
    pub fn set_reach(&self, reach: Reach, one: &'static str) {
        if reach.is_empty() {
            return;
        }
        let reach = Rc::new(reach);
        let mut affects = Vec::new();
        for (field, row) in &self.rows {
            let found = reach.of(*field);
            affects.push((
                *field,
                words::affected(found.connections, found.others(), one),
            ));
            if !found.nearer.is_empty() {
                let button = nearer::button(&reach, *field, one, &self.tree, &self.safe);
                // On the left of the list.
                let list = self.list(*field);
                row.remove(list);
                row.add_suffix(&button);
                row.add_suffix(list);
            }
        }
        self.affects.replace(affects);
    }

    /// The first control.
    pub fn first(&self) -> gtk::Widget {
        self.login.clone().upcast()
    }

    /// Adds the categories to a window, after those that it has already.
    pub fn add_to(&self, window: &ConfigWindow) {
        self.add_with_note(window, None);
    }

    /// The same, with a text at the top of each page.
    pub fn add_with_note(&self, window: &ConfigWindow, text: Option<&str>) {
        let places = Category::ALL.map(|category| {
            let mut page = self.page(category);
            if let Some(text) = text {
                page.insert(0, note(text).upcast());
            }
            window.add(category.name(), category.icon(), &page)
        });
        self.first.set(places[0]);
    }

    /// What belongs to a category, from top to bottom.
    fn page(&self, category: Category) -> Vec<gtk::Widget> {
        let mut page = match category {
            Category::Login => vec![group(
                "",
                &[
                    self.row(Field::Login),
                    self.user.upcast_ref(),
                    self.agent_key.root.upcast_ref(),
                    self.credential_row.upcast_ref(),
                    self.own_login.root.upcast_ref(),
                ],
            )],
            Category::Connection => vec![
                group(
                    "Route",
                    &[
                        self.row(Field::Jump),
                        self.row(Field::Algorithms),
                        self.methods_row.upcast_ref(),
                    ],
                ),
                self.methods_note.clone().upcast(),
                group(
                    "After login",
                    &[
                        self.row(Field::Commands),
                        self.lines_row.upcast_ref(),
                        self.lines_on.upcast_ref(),
                    ],
                ),
                self.lines_note.clone().upcast(),
            ],
            Category::Logging => vec![
                group("", &[self.row(Field::Logging)]),
                self.log_note.clone().upcast(),
            ],
            Category::Appearance => vec![
                group(
                    "Label",
                    &[
                        self.row(Field::Label),
                        self.label_text.upcast_ref(),
                        self.label_color_row.upcast_ref(),
                    ],
                ),
                group(
                    "Terminal",
                    &[self.row(Field::Colors), self.row(Field::Highlight)],
                ),
            ],
        };
        // A template does not apply to any session.
        if self.purpose != Purpose::Template {
            let when = match category {
                Category::Appearance => AT_ONCE,
                _ => AT_NEXT_CONNECT,
            };
            page.push(note(when).upcast());
        }
        page
    }

    /// Where to correct a mistake that `read` or a check of the result found.
    /// `None` if it is not in these fields.
    pub fn problem(&self, error: &TreeError) -> Option<Problem> {
        let mut text = error.to_string();
        let (category, widget): (_, &gtk::Widget) = match error {
            TreeError::NoCredential => (Category::Login, self.credential_row.upcast_ref()),
            TreeError::NoOwnLogin => (Category::Login, self.own_login.root.upcast_ref()),
            TreeError::OwnLoginInTemplate => (Category::Login, self.login.upcast_ref()),
            TreeError::Address(AddressError::MissingUser) => {
                text = "Enter the user name.".into();
                (Category::Login, self.user.upcast_ref())
            }
            TreeError::Address(AddressError::BadUser) => (Category::Login, self.user.upcast_ref()),
            TreeError::Address(AddressError::BadFingerprint) => {
                (Category::Login, self.agent_key.root.upcast_ref())
            }
            TreeError::NoJump
            | TreeError::JumpLoop(_)
            | TreeError::ManyJumps(_)
            | TreeError::LostJump(_)
            | TreeError::LostInventoryJump(_) => (Category::Connection, self.jump.upcast_ref()),
            TreeError::NoMethod(_) => (Category::Connection, self.methods_row.upcast_ref()),
            TreeError::BadCommands => (Category::Connection, self.lines.upcast_ref()),
            TreeError::BadLabel => (Category::Appearance, self.label_text.upcast_ref()),
            _ => return None,
        };
        Some(Problem {
            text,
            category: self.first.get() + category as usize,
            widget: widget.clone(),
        })
    }

    /// Shows in the sidebar how many settings are not inherited.
    pub fn count_in(&self, window: &ConfigWindow) {
        for category in Category::ALL {
            let fields = Field::ALL.into_iter();
            let own = fields.filter(|field| {
                let list = self.list(*field);
                Category::of(*field) == category
                    && match self.purpose {
                        Purpose::Several => list.selected() >= self.before,
                        _ => self.place(list) != FROM_FOLDER,
                    }
            });
            let text = match (own.count(), self.purpose) {
                (0, _) => String::new(),
                (count, Purpose::Several) => words::count(count, "change"),
                (count, _) => format!("{count} set here"),
            };
            window.set_remark(self.first.get() + category as usize, &text);
        }
    }

    fn follow_changes(self: &Rc<Self>) {
        for entry in [&self.user, &self.label_text] {
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(fields) = weak.upgrade() {
                    (fields.changed)();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.lines.buffer().connect_changed(move |_| {
            if let Some(fields) = weak.upgrade() {
                (fields.changed)();
            }
        });
        let weak = Rc::downgrade(self);
        self.lines_on.connect_active_notify(move |_| {
            if let Some(fields) = weak.upgrade() {
                (fields.changed)();
            }
        });
        for list in [
            &self.login,
            &self.jump,
            &self.algorithms,
            &self.logging,
            &self.commands,
            &self.label,
            &self.label_color,
            &self.colors,
            &self.highlight,
        ] {
            let weak = Rc::downgrade(self);
            list.connect_selected_notify(move |_| {
                // Later, because this may change the list that is reporting.
                let weak = weak.clone();
                glib::idle_add_local_once(move || {
                    if let Some(fields) = weak.upgrade() {
                        (fields.changed)();
                    }
                });
            });
        }
    }

    /// Shows these settings instead of what the fields contain.
    pub fn fill(&self, settings: &Settings) {
        let choose = |list: &gtk::DropDown, place: u32| list.set_selected(self.before + place);
        self.user.set_text("");
        choose(
            &self.login,
            match &settings.login {
                None => FROM_FOLDER,
                Some(Login::Ask { user }) => {
                    self.user.set_text(user.as_deref().unwrap_or_default());
                    ASK
                }
                Some(Login::Agent { user, key }) => {
                    self.user.set_text(user);
                    self.agent_key.choose(key.clone());
                    AGENT
                }
                Some(Login::Credential { id }) => {
                    self.credential.choose(*id);
                    CREDENTIAL
                }
                Some(Login::Own { id }) => {
                    self.own_login.choose(*id);
                    OWN_LOGIN
                }
            },
        );
        choose(
            &self.jump,
            place_of(&self.jump, &self.jumps, settings.jump, |jump| {
                words::jump(&self.tree, jump)
            }),
        );
        let algorithms = settings.algorithms.clone();
        self.methods
            .choose(&algorithms.unwrap_or_default().selection());
        choose(
            &self.algorithms,
            match settings.algorithms {
                None => FROM_FOLDER,
                Some(Algorithms::From(weakest)) => {
                    let at = Strength::ALL.iter().position(|other| *other == weakest);
                    at.map_or(FROM_FOLDER, |at| at as u32 + 1)
                }
                Some(Algorithms::Own(_)) => OWN_METHODS,
            },
        );
        let commands = settings.commands.clone().unwrap_or_default();
        self.lines.buffer().set_text(&commands.lines.join("\n"));
        self.imported_lines.set(commands.off);
        self.lines_on.set_active(!commands.off);
        choose(
            &self.commands,
            match &settings.commands {
                None => FROM_FOLDER,
                Some(commands) if commands.lines.is_empty() => NO_COMMANDS,
                Some(_) => COMMANDS,
            },
        );
        let place = |at: Option<usize>| at.map_or(FROM_FOLDER, |at| at as u32 + 1);
        let logging = settings.logging;
        let mut values = LOGGING.iter();
        choose(
            &self.logging,
            place(values.position(|(value, _)| Some(*value) == logging)),
        );
        self.label_text.set_text("");
        choose(
            &self.label,
            match &settings.label {
                None => FROM_FOLDER,
                Some(Label::None) => NO_LABEL,
                Some(Label::Shown { text, color }) => {
                    self.label_text.set_text(text);
                    let at = LabelColor::ALL.iter().position(|other| other == color);
                    self.label_color.set_selected(at.unwrap_or(0) as u32);
                    OWN_LABEL
                }
            },
        );
        let colors = settings.colors;
        let mut schemes = Scheme::ALL.iter();
        choose(
            &self.colors,
            place(schemes.position(|scheme| Some(*scheme) == colors)),
        );
        let sets = self.safe.library.highlight_sets();
        choose(
            &self.highlight,
            place_of(
                &self.highlight,
                &self.highlights,
                settings.highlight,
                |highlight| words::highlight(&sets, highlight),
            ),
        );
    }

    /// The chosen entry, counted from "From folder".
    fn place(&self, list: &gtk::DropDown) -> u32 {
        list.selected().saturating_sub(self.before)
    }

    /// The settings that are not "Leave unchanged".
    pub fn chosen(&self) -> Vec<Field> {
        Field::ALL
            .into_iter()
            .filter(|field| self.list(*field).selected() >= self.before)
            .collect()
    }

    fn list(&self, field: Field) -> &gtk::DropDown {
        match field {
            Field::Login => &self.login,
            Field::Jump => &self.jump,
            Field::Algorithms => &self.algorithms,
            Field::Logging => &self.logging,
            Field::Commands => &self.commands,
            Field::Label => &self.label,
            Field::Colors => &self.colors,
            Field::Highlight => &self.highlight,
        }
    }

    pub fn read(&self) -> Result<Settings, TreeError> {
        let settings = self.settings();
        if self.place(&self.login) == CREDENTIAL && settings.login.is_none() {
            return Err(TreeError::NoCredential);
        }
        if self.place(&self.login) == OWN_LOGIN && settings.login.is_none() {
            return Err(TreeError::NoOwnLogin);
        }
        // Not the same as "none", so it is not taken for that.
        if self.place(&self.commands) == COMMANDS
            && settings
                .commands
                .as_ref()
                .is_some_and(|commands| commands.lines.is_empty())
        {
            return Err(TreeError::BadCommands);
        }
        Ok(settings)
    }

    /// For an inventory server, or a group or device with this name: also refuses a jump
    /// host with too many others before it. One that is gone can stay, and is
    /// reported when connecting.
    pub fn read_for_inventory(&self, name: &str) -> Result<Settings, TreeError> {
        let settings = self.read()?;
        settings.check()?;
        let jump = settings.jump.unwrap_or_default();
        match self.tree.jumps_for_device(name, jump) {
            Ok(_) | Err(TreeError::LostInventoryJump(_)) => Ok(settings),
            Err(error) => Err(error),
        }
    }

    fn settings(&self) -> Settings {
        let at = |list| (self.place(list) as usize).checked_sub(1);
        Settings {
            commands: self.commands(),
            jump: at(&self.jump).and_then(|at| self.jumps.borrow().get(at).copied()),
            login: self.login(),
            algorithms: self.algorithms(),
            label: self.own_label(),
            colors: at(&self.colors).and_then(|at| Scheme::ALL.get(at)).copied(),
            highlight: at(&self.highlight).and_then(|at| self.highlights.borrow().get(at).copied()),
            logging: at(&self.logging)
                .and_then(|at| LOGGING.get(at))
                .map(|(value, _)| *value),
        }
    }

    fn login(&self) -> Option<Login> {
        match self.place(&self.login) {
            ASK => {
                let user = self.user.text().trim().to_owned();
                Some(Login::Ask {
                    user: (!user.is_empty()).then_some(user),
                })
            }
            AGENT => Some(Login::Agent {
                user: self.user.text().trim().to_owned(),
                key: self.agent_key.chosen(),
            }),
            CREDENTIAL => self.credential.chosen().map(|id| Login::Credential { id }),
            OWN_LOGIN => self.own_login.chosen().map(|id| Login::Own { id }),
            _ => None,
        }
    }

    fn algorithms(&self) -> Option<Algorithms> {
        match self.place(&self.algorithms) {
            OWN_METHODS => Some(Algorithms::Own(self.methods.chosen())),
            place => {
                let weakest = Strength::ALL.get((place as usize).checked_sub(1)?)?;
                Some(Algorithms::From(*weakest))
            }
        }
    }

    fn commands(&self) -> Option<Commands> {
        match self.place(&self.commands) {
            NO_COMMANDS => Some(Commands::default()),
            COMMANDS => {
                let text = text_of(&self.lines);
                Some(Commands {
                    lines: text.trim_end().lines().map(str::to_owned).collect(),
                    off: self.imported_lines.get() && !self.lines_on.is_active(),
                })
            }
            _ => None,
        }
    }

    fn own_label(&self) -> Option<Label> {
        match self.place(&self.label) {
            NO_LABEL => Some(Label::None),
            OWN_LABEL => {
                let color = LabelColor::ALL.get(self.label_color.selected() as usize);
                Some(Label::Shown {
                    text: self.label_text.text().trim().to_owned(),
                    color: color.copied().unwrap_or(LabelColor::Red),
                })
            }
            _ => None,
        }
    }

    /// Shows what is inherited, and only the fields that are needed.
    pub fn refresh(&self, above: Above) {
        for (field, row) in &self.rows {
            let (value, origin) = match &above {
                Above::Unknown => (None, None),
                Above::Folder(parent) => {
                    let (value, origin) = self.inherited(*field, *parent);
                    let name = match origin {
                        Origin::Folder(id) => self.tree.get(id).map(|item| item.name.clone()),
                        _ => None,
                    };
                    (Some(value), name)
                }
                Above::Inventory(inherited) => (
                    Some(words::setting_or_default(
                        *field,
                        inherited.settings.clone(),
                        &self.tree,
                        &self.safe,
                    )),
                    inherited.origin(*field).map(str::to_owned),
                ),
            };
            let origin = origin.map(|name| words::shortened(&name, MAX_ORIGIN_CHARS));
            let from = match (&above, &origin) {
                (Above::Folder(Some(_)) | Above::Unknown, _) => "From folder".into(),
                (Above::Inventory(_), Some(name)) => format!("From {name}"),
                (Above::Folder(None) | Above::Inventory(_), _) => NOT_SET.into(),
            };
            let text = match value {
                Some(value) => format!("{from} ({value})"),
                None => from,
            };
            let list = self.list(*field);
            rename(list, self.before, &text);
            let is_inherited = self.place(list) == FROM_FOLDER;
            let origin: String = match (&above, origin) {
                // The summary says what changes.
                _ if self.purpose == Purpose::Several => String::new(),
                _ if !is_inherited => "Set here".into(),
                (_, Some(name)) => format!("Inherited from {name}"),
                (Above::Folder(Some(_)), None) => "Not set in any folder".into(),
                // The list says so already.
                _ => String::new(),
            };
            let affects = self.affects.borrow();
            let affects = affects.iter().find(|(other, _)| other == field);
            let lines = [Some(origin), affects.map(|(_, text)| text.clone())];
            let lines: Vec<_> = lines
                .into_iter()
                .flatten()
                .filter(|l| !l.is_empty())
                .collect();
            row.set_subtitle(&lines.join("\n"));
        }
        let has_label = self.place(&self.label) == OWN_LABEL;
        self.label_text.set_visible(has_label);
        self.label_color_row.set_visible(has_label);
        let method = self.place(&self.login);
        self.user.set_visible(matches!(method, ASK | AGENT));
        self.user.set_title(match method {
            ASK => "User name (leave empty to be asked for it)",
            _ => "User name",
        });
        self.agent_key.root.set_visible(method == AGENT);
        if method == AGENT {
            self.agent_key.load(&self.safe);
        }
        self.credential_row.set_visible(method == CREDENTIAL);
        self.own_login.root.set_visible(method == OWN_LOGIN);
        let own_methods = self.algorithms();
        let has_picker = matches!(own_methods, Some(Algorithms::Own(_)));
        self.methods_row.set_visible(has_picker);
        // An own selection starts with what was chosen before.
        if let Some(level @ Algorithms::From(_)) = &own_methods {
            self.methods.choose(&level.selection());
        }
        let is_risky = own_methods.is_some_and(|algorithms| !algorithms.is_secure());
        self.methods_note.set_visible(is_risky);
        let own_lines = self.place(&self.commands) == COMMANDS;
        self.lines_row.set_visible(own_lines);
        self.lines_note.set_visible(own_lines);
        self.lines_on
            .set_visible(own_lines && self.imported_lines.get());
        let logging = self.settings().logging.unwrap_or_else(|| match &above {
            Above::Inventory(inherited) => inherited.settings.logging.unwrap_or_default(),
            Above::Folder(parent) if self.purpose != Purpose::Several => {
                self.tree.inherited(*parent, |s| &s.logging).value
            }
            Above::Folder(_) | Above::Unknown => Logging::Off,
        });
        self.log_note.set_visible(logging != Logging::Off);
    }

    /// In words, what something in this folder inherits, and from where.
    fn inherited(&self, field: Field, parent: Option<Id>) -> (String, Origin) {
        let (tree, library) = (&self.tree, &self.safe.library);
        let mut values = Settings::default();
        // Takes the value into `values` and returns where it comes from.
        macro_rules! take {
            ($setting:ident) => {{
                let found = tree.inherited(parent, |s| &s.$setting);
                values.$setting = Some(found.value);
                found.origin
            }};
        }
        let origin = match field {
            Field::Login => take!(login),
            Field::Jump => {
                let origin = take!(jump);
                // A jump host in the folder that it is set for connects directly.
                let host = values.jump.and_then(Jump::host);
                if matches!(self.purpose, Purpose::Item(Some(id)) if host == Some(id)) {
                    values.jump = Some(Jump::None);
                }
                origin
            }
            Field::Algorithms => take!(algorithms),
            Field::Logging => take!(logging),
            Field::Commands => take!(commands),
            Field::Label => take!(label),
            Field::Colors => {
                let origin = take!(colors);
                if origin == Origin::Default {
                    values.colors = Some(library.default_scheme());
                }
                origin
            }
            Field::Highlight => take!(highlight),
        };
        (words::setting(field, &values, tree, &self.safe), origin)
    }
}

/// The place of a value in a list, counted from "From folder". One that is gone
/// is added, so that it stays visible until another one is chosen.
fn place_of<T: Copy + PartialEq>(
    list: &gtk::DropDown,
    values: &RefCell<Vec<T>>,
    value: Option<T>,
    name: impl Fn(T) -> String,
) -> u32 {
    let Some(value) = value else {
        return FROM_FOLDER;
    };
    let mut values = values.borrow_mut();
    let at = values.iter().position(|other| *other == value);
    let at = at.unwrap_or_else(|| {
        if let Some(texts) = list.model().and_downcast::<gtk::StringList>() {
            texts.append(&name(value));
        }
        values.push(value);
        values.len() - 1
    });
    at as u32 + 1
}

/// All connections that can be a jump host, with "none" as the first one.
fn jumps(tree: &Tree, own: Option<Id>) -> (Vec<Jump>, Vec<String>) {
    let (mut jumps, mut names) = (vec![Jump::None], vec!["None".to_owned()]);
    for (id, _) in tree.walk(None) {
        if !tree.is_folder(id) && Some(id) != own {
            jumps.push(Jump::Via(id));
            names.push(words::full_path(tree, id));
        }
    }
    (jumps, names)
}

/// All highlight sets, with "none" as the first one.
fn highlights(safe: &Safe) -> (Vec<Highlight>, Vec<String>) {
    let (mut choices, mut names) = (vec![Highlight::None], vec!["None".to_owned()]);
    for set in safe.library.highlight_sets() {
        choices.push(Highlight::Set(set.id));
        names.push(set.name);
    }
    (choices, names)
}

/// Changes the text of a choice and keeps what is selected.
fn rename(list: &gtk::DropDown, at: u32, text: &str) {
    let Some(texts) = list.model().and_downcast::<gtk::StringList>() else {
        return;
    };
    if texts.string(at).as_deref() == Some(text) {
        return;
    }
    let selected = list.selected();
    texts.splice(at, 1, &[text]);
    list.set_selected(selected);
}
