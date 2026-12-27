//! The fields for the connection settings, the same in all edit dialogs.

use std::cell::{Cell, RefCell};
use std::rc::{Rc, Weak};
use std::sync::Arc;

use gtk::glib;
use gtk::prelude::*;
use ropewalk_core::algorithms::{Algorithms, Strength};
use ropewalk_core::inventory::Remote;
use ropewalk_core::settings::{
    Commands, Field, Highlight, Jump, Label, LabelColor, Logging, Login, MAX_LABEL_CHARS, Origin,
    Scheme, Settings,
};
use ropewalk_core::tree::{Id, Tree, TreeError};

use crate::edit_dialog::{drop_down, entry, note, scrolled, text_of, text_view};
use crate::method_picker::MethodPicker;
use crate::pickers::{AgentPicker, CredentialPicker, OwnLogin};
use crate::safe::Safe;
use crate::words;

pub const LEAVE_UNCHANGED: &str = "Leave unchanged";
pub const WHEN_IT_APPLIES: &str = "Label, colours and highlighting change at once in open \
                                   sessions. Everything else applies the next time a session \
                                   connects.";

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
/// A longer name would make the dialog too wide.
const MAX_ORIGIN_CHARS: usize = 30;

const LOGGING: [(Logging, &str); 3] = [
    (Logging::Off, "Off"),
    (Logging::Plain, "Plain text"),
    (Logging::Raw, "Raw"),
];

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

    /// "From Zurich"
    fn origin(&self, field: Field) -> String {
        match self.from.iter().find(|(other, _)| *other == field) {
            Some((_, name)) => format!("From {}", words::shortened(name, MAX_ORIGIN_CHARS)),
            None => NOT_SET.into(),
        }
    }
}

pub struct SettingsFields {
    purpose: Purpose,
    /// Entries in each list before "From folder".
    before: u32,
    tree: Arc<Tree>,
    safe: Rc<Safe>,
    login: gtk::DropDown,
    user: gtk::Entry,
    credential: Rc<CredentialPicker>,
    own_login: Rc<OwnLogin>,
    agent_key: Rc<AgentPicker>,
    /// What the list of jump hosts contains after "From folder".
    jumps: RefCell<Vec<Jump>>,
    jump: gtk::DropDown,
    algorithms: gtk::DropDown,
    methods: Rc<MethodPicker>,
    methods_note: gtk::Label,
    commands: gtk::DropDown,
    lines: gtk::TextView,
    lines_box: gtk::ScrolledWindow,
    lines_note: gtk::Label,
    /// Only there for lines from an import that were not confirmed yet.
    lines_on: gtk::CheckButton,
    imported_lines: Cell<bool>,
    logging: gtk::DropDown,
    log_note: gtk::Label,
    label: gtk::DropDown,
    label_text: gtk::Entry,
    label_color: gtk::DropDown,
    /// Text and colour.
    own_label: gtk::Box,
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
        let lines = text_view("");
        lines.set_monospace(true);
        let fields = Rc::new_cyclic(|weak: &Weak<Self>| Self {
            purpose,
            before: several.into(),
            tree: tree.clone(),
            safe: safe.clone(),
            login: {
                let mut names = vec!["Ask at each connect", "SSH agent", "Saved credential"];
                if matches!(purpose, Purpose::Item(_) | Purpose::Inventory) {
                    names.push("Own login");
                }
                list(&names)
            },
            user: entry(""),
            credential: CredentialPicker::new(
                safe,
                match &settings.login {
                    Some(Login::Credential { id }) => Some(*id),
                    _ => None,
                },
                {
                    let weak = weak.clone();
                    move || {
                        if let Some(fields) = weak.upgrade() {
                            (fields.changed)();
                        }
                    }
                },
            ),
            own_login: OwnLogin::new(safe, {
                let weak = weak.clone();
                move || {
                    if let Some(fields) = weak.upgrade() {
                        (fields.changed)();
                    }
                }
            }),
            agent_key: AgentPicker::new(None),
            jump: refs(&jump_names),
            jumps: RefCell::new(jumps),
            algorithms: {
                let mut names = Strength::ALL.map(words::weakest_allowed).to_vec();
                names.push("Own selection");
                list(&names)
            },
            methods: MethodPicker::new({
                let weak = weak.clone();
                move || {
                    if let Some(fields) = weak.upgrade() {
                        (fields.changed)();
                    }
                }
            }),
            methods_note: note(words::WEAK_IS_RISKY),
            commands: list(&["None", "These lines"]),
            lines_box: scrolled(&lines),
            lines,
            lines_note: note(words::COMMANDS_ARE_READABLE),
            imported_lines: Cell::default(),
            lines_on: gtk::CheckButton::with_label("Send these imported lines"),
            logging: list(&LOGGING.map(|(_, name)| name)),
            log_note: note(words::LOGS_ARE_PRIVATE),
            label: list(&["None", "Own label"]),
            label_text: gtk::Entry::builder()
                .hexpand(true)
                .activates_default(true)
                .max_length(MAX_LABEL_CHARS as i32)
                .placeholder_text("For example PRODUCTION")
                .build(),
            label_color: drop_down(&LabelColor::ALL.map(words::label_color)),
            own_label: gtk::Box::builder().spacing(6).build(),
            colors: list(&Scheme::ALL.map(words::scheme)),
            highlight: refs(&highlight_names),
            highlights: RefCell::new(highlights),
            changed: Box::new(changed),
        });
        fields.own_label.append(&fields.label_text);
        fields.own_label.append(&fields.label_color);
        for (widget, name) in [
            (
                fields.lines.upcast_ref::<gtk::Widget>(),
                "Commands after login",
            ),
            (fields.label_text.upcast_ref(), "Text of the label"),
            (fields.label_color.upcast_ref(), "Colour of the label"),
        ] {
            widget.update_property(&[gtk::accessible::Property::Label(name)]);
        }
        if !several {
            fields.fill(settings);
        }
        fields.follow_changes();
        fields
    }

    /// The widgets with their names, from top to bottom.
    pub fn rows(&self) -> Vec<(&'static str, gtk::Widget)> {
        vec![
            ("Login", self.login.clone().upcast()),
            ("User name", self.user.clone().upcast()),
            ("Key", self.agent_key.root.clone().upcast()),
            ("Credential", self.credential.root.clone().upcast()),
            ("Own login", self.own_login.root.clone().upcast()),
            ("Jump host", self.jump.clone().upcast()),
            ("Algorithms", self.algorithms.clone().upcast()),
            ("", self.methods.root.clone().upcast()),
            ("", self.methods_note.clone().upcast()),
            ("Logging", self.logging.clone().upcast()),
            ("", self.log_note.clone().upcast()),
            ("After login", self.commands.clone().upcast()),
            ("", self.lines_box.clone().upcast()),
            ("", self.lines_on.clone().upcast()),
            ("", self.lines_note.clone().upcast()),
            ("Label", self.label.clone().upcast()),
            ("", self.own_label.clone().upcast()),
            ("Colours", self.colors.clone().upcast()),
            ("Highlighting", self.highlight.clone().upcast()),
        ]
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
        self.lines_on.connect_toggled(move |_| {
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
        for field in Field::ALL {
            let from = match &above {
                Above::Folder(None) => NOT_SET.into(),
                Above::Folder(Some(_)) | Above::Unknown => "From folder".into(),
                Above::Inventory(inherited) => inherited.origin(field),
            };
            let value = match &above {
                Above::Unknown => None,
                Above::Folder(parent) => Some(self.inherited(field, *parent)),
                Above::Inventory(inherited) => {
                    Some(self.or_default(field, inherited.settings.clone()))
                }
            };
            let text = match value {
                Some(value) => format!("{from} ({value})"),
                None => from,
            };
            rename(self.list(field), self.before, &text);
        }
        self.own_label
            .set_visible(self.place(&self.label) == OWN_LABEL);
        let method = self.place(&self.login);
        self.user.set_visible(matches!(method, ASK | AGENT));
        self.user.set_placeholder_text(match method {
            ASK => Some("Leave empty to be asked for it"),
            _ => None,
        });
        self.agent_key.root.set_visible(method == AGENT);
        if method == AGENT {
            self.agent_key.load(&self.safe);
        }
        self.credential.root.set_visible(method == CREDENTIAL);
        self.own_login.root.set_visible(method == OWN_LOGIN);
        let own_methods = self.algorithms();
        let has_picker = matches!(own_methods, Some(Algorithms::Own(_)));
        self.methods.root.set_visible(has_picker);
        // An own selection starts with what was chosen before.
        if let Some(level @ Algorithms::From(_)) = &own_methods {
            self.methods.choose(&level.selection());
        }
        let is_risky = own_methods.is_some_and(|algorithms| !algorithms.is_secure());
        self.methods_note.set_visible(is_risky);
        let own_lines = self.place(&self.commands) == COMMANDS;
        self.lines_box.set_visible(own_lines);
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

    /// In words, one of these settings. What is not set has its usual value.
    fn or_default(&self, field: Field, settings: Settings) -> String {
        let scheme = self.safe.library.default_scheme();
        let all = Settings {
            commands: settings.commands.or(Some(Commands::default())),
            logging: settings.logging.or(Some(Logging::default())),
            colors: settings.colors.or(Some(scheme)),
            highlight: settings.highlight.or(Some(Highlight::None)),
            label: settings.label.or(Some(Label::None)),
            jump: settings.jump.or(Some(Jump::None)),
            login: settings.login.or(Some(Login::default())),
            algorithms: settings.algorithms.or(Some(Algorithms::default())),
        };
        words::setting(field, &all, &self.tree, &self.safe)
    }

    /// In words, what something in this folder inherits.
    fn inherited(&self, field: Field, parent: Option<Id>) -> String {
        let (tree, library) = (&self.tree, &self.safe.library);
        let mut values = Settings::default();
        match field {
            Field::Login => values.login = Some(tree.inherited(parent, |s| &s.login).value),
            Field::Jump => {
                let jump = tree.inherited(parent, |s| &s.jump).value;
                // A jump host in the folder that it is set for connects directly.
                let own =
                    matches!(self.purpose, Purpose::Item(Some(id)) if jump.host() == Some(id));
                values.jump = Some(if own { Jump::None } else { jump });
            }
            Field::Algorithms => {
                values.algorithms = Some(tree.inherited(parent, |s| &s.algorithms).value);
            }
            Field::Logging => values.logging = Some(tree.inherited(parent, |s| &s.logging).value),
            Field::Commands => {
                values.commands = Some(tree.inherited(parent, |s| &s.commands).value);
            }
            Field::Label => values.label = Some(tree.inherited(parent, |s| &s.label).value),
            Field::Colors => {
                let colors = tree.inherited(parent, |s| &s.colors);
                values.colors = Some(match colors.origin {
                    Origin::Default => library.default_scheme(),
                    _ => colors.value,
                });
            }
            Field::Highlight => {
                values.highlight = Some(tree.inherited(parent, |s| &s.highlight).value);
            }
        }
        words::setting(field, &values, tree, &self.safe)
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
