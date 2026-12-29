//! The window for one server of any source, see `design/netbox-server.png`. What
//! can be chosen comes from the [`Shape`] of the server.

use std::cell::RefCell;
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use ropewalk_core::inventory::{
    self, Catalog, Filters, Inventory, ReadError, SYNC_MINUTES, Server, ServerError, Shape, Source,
};
use ropewalk_core::reach::Reach;
use secrecy::{ExposeSecret, SecretString};

use crate::config_window::{
    ConfigWindow, Problem, Saving, choice_row, control_row, entry_row, explained_group, group,
    switch_row, wide_row,
};
use crate::dialogs::{self, Ask, CANCEL, CONTINUE};
use crate::edit_dialog::{drop_down, note, port_row, show_error};
use crate::inventories::needs_sync;
use crate::safe::Safe;
use crate::settings_fields::{Above, Inherited, Purpose, SettingsFields};
use crate::tag_picker::TagPicker;
use crate::words;
use crate::wrap::wrap_box;

/// Time without a change before the server is asked again.
const PATIENCE: Duration = Duration::from_millis(400);
const NOT_CONNECTED: &str = "Test the connection to see what matches.";
const NOT_TESTED: &str = "Shows the version of the server and how many devices match.";
const TEST_FIRST: &str = "Test the connection first";
const TOKEN_AGAIN: &str = "The address has changed. Enter the API token again, so that the saved one only goes to the \
     server it was entered for.";

// The places of the categories.
const SERVER: usize = 0;
const SYNC: usize = 1;
const DEVICES: usize = 2;
const TREE: usize = 3;

/// What the user has entered, and where the connection was allowed without
/// encryption.
pub struct Draft {
    pub server: Server,
    pub token: Option<SecretString>,
    pub allowed: Option<String>,
}

pub struct ServerDialog {
    pub window: Rc<ConfigWindow>,
    safe: Rc<Safe>,
    source: Arc<dyn Source>,
    start: Server,
    /// What was set when the window was opened.
    shown: Server,
    /// Whether the vault has a token for it.
    has_token: bool,
    name: adw::EntryRow,
    address: adw::EntryRow,
    token: adw::PasswordEntryRow,
    ca_file: adw::EntryRow,
    port: adw::SpinRow,
    connect_to: gtk::DropDown,
    include: gtk::DropDown,
    include_row: adw::ActionRow,
    only_with_address: adw::SwitchRow,
    hide_empty: adw::SwitchRow,
    /// When to sync, "by hand" first.
    sync: gtk::DropDown,
    settings: Rc<SettingsFields>,
    /// What the fields below are made for.
    shape: RefCell<Shape>,
    levels: RefCell<Vec<(String, gtk::ToggleButton)>>,
    level_box: gtk::Box,
    filters: RefCell<Vec<(String, Rc<TagPicker>)>>,
    filter_box: gtk::Box,
    test: gtk::Button,
    /// It also shows the result.
    test_row: adw::ActionRow,
    catalog: RefCell<Option<Arc<Catalog>>>,
    /// Address and certificate file that `catalog` came from.
    tested: RefCell<Option<(String, Option<String>)>>,
    /// The last answer, and the filters it was for.
    read: RefCell<Option<(Filters, Inventory)>>,
    /// The filters that are being asked for.
    asking: RefCell<Option<Filters>>,
    running: RefCell<Option<glib::JoinHandle<()>>>,
    allowed: RefCell<Option<String>>,
}

fn first_upper(text: &str) -> String {
    let mut chars = text.chars();
    let first = chars.next().into_iter().flat_map(char::to_uppercase);
    first.collect::<String>() + chars.as_str()
}

impl ServerDialog {
    pub fn new(safe: &Rc<Safe>, source: Arc<dyn Source>, is_new: bool, draft: Draft) -> Rc<Self> {
        let start = draft.server;
        let shown = start.clone();
        let what = if is_new { "Add" } else { "Edit" };
        let heading = format!("{what} {} server", source.name());
        let window = ConfigWindow::new(&heading);
        let saved = safe.library.servers();
        let saved = saved.into_iter().find(|server| server.id == start.id);
        let this = Rc::new_cyclic(|weak: &Weak<Self>| {
            let changed = || {
                let weak = weak.clone();
                move || {
                    if let Some(this) = weak.upgrade() {
                        this.refresh();
                    }
                }
            };
            let switch = |text: &str, active| {
                let row = switch_row(text, "", active);
                let changed = changed();
                row.connect_active_notify(move |_| changed());
                row
            };
            let include = drop_down(&[]);
            let test = gtk::Button::builder()
                .label("Test connection")
                .valign(gtk::Align::Center)
                .build();
            let example = format!("https://{}.example.net", source.key());
            Self {
                window,
                safe: safe.clone(),
                source,
                has_token: safe.vault.token(start.id).is_ok(),
                name: entry_row("Name", &start.name),
                address: entry_row(&format!("Address, for example {example}"), &start.address),
                token: adw::PasswordEntryRow::builder()
                    .activates_default(true)
                    .build(),
                ca_file: entry_row(
                    "Certificate file (only for an own certificate authority)",
                    start.ca_file.as_deref().unwrap_or_default(),
                ),
                port: port_row(start.port),
                connect_to: drop_down(&["Primary IP address", "Device name"]),
                include_row: choice_row("Include", "", &include),
                include,
                only_with_address: switch(
                    "Only with a primary IP address",
                    start.filters.only_with_address,
                ),
                hide_empty: switch("Hide empty groups", start.hide_empty),
                sync: {
                    let mut texts = vec!["By hand and after each start".to_owned()];
                    texts.extend(SYNC_MINUTES.map(|minutes| {
                        let time = words::duration(u64::from(minutes) * 60);
                        format!("Also every {}", time.trim_start_matches("1 "))
                    }));
                    let texts: Vec<_> = texts.iter().map(String::as_str).collect();
                    let list = drop_down(&texts);
                    let mut times = SYNC_MINUTES.iter();
                    let at = times.position(|minutes| Some(*minutes) == start.sync_minutes);
                    list.set_selected(at.map_or(0, |at| at as u32 + 1));
                    list
                },
                settings: SettingsFields::new(
                    &safe.library.tree(),
                    safe,
                    Purpose::Inventory,
                    &start.settings,
                    changed(),
                ),
                shape: RefCell::default(),
                levels: RefCell::default(),
                level_box: wrap_box(),
                filters: RefCell::default(),
                filter_box: gtk::Box::new(gtk::Orientation::Vertical, 0),
                test_row: control_row("Connection to the server", NOT_TESTED, &test),
                test,
                catalog: RefCell::default(),
                tested: RefCell::default(),
                read: RefCell::default(),
                asking: RefCell::default(),
                running: RefCell::default(),
                allowed: RefCell::new(draft.allowed),
                // The token belongs to the address that was saved with it.
                start: saved.unwrap_or(start),
                shown: shown.clone(),
            }
        });
        if let Some(token) = draft.token {
            this.token.set_text(token.expose_secret());
        }
        this.arrange(&shown);
        this.show_shape(this.source.shape(), &shown);
        this.follow_changes();
        this.refresh();
        // A saved server was allowed before, so its preview can start.
        if !is_new && this.is_as_saved() {
            this.run_test();
        }
        this
    }

    fn arrange(self: &Rc<Self>, shown: &Server) {
        self.port.set_title("SSH port");
        self.level_box.add_css_class("in-row");
        self.connect_to.set_selected(shown.connect_by_name.into());
        let choose = gtk::Button::builder()
            .label("Choose…")
            .valign(gtk::Align::Center)
            .build();
        let weak = Rc::downgrade(self);
        choose.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.choose_file();
            }
        });
        self.ca_file.add_suffix(&choose);
        self.window.add(
            "Server",
            "network-server-symbolic",
            &[
                group(
                    "",
                    &[
                        self.name.upcast_ref(),
                        self.address.upcast_ref(),
                        self.token.upcast_ref(),
                        self.ca_file.upcast_ref(),
                    ],
                ),
                note(
                    "The token is stored in the vault. One without write permission is enough: \
                     Ropewalk only reads.",
                )
                .upcast(),
                group("", &[self.test_row.upcast_ref()]),
            ],
        );
        let sync = choice_row("When to sync", "", &self.sync);
        self.window.add(
            "Sync",
            "view-refresh-symbolic",
            &[
                group("", &[sync.upcast_ref()]),
                note(
                    "Ropewalk syncs by itself only while the vault is open, because it needs the \
                     token.",
                )
                .upcast(),
            ],
        );
        let connect_to = choice_row("Connect to", "", &self.connect_to);
        self.window.add(
            "Devices",
            "computer-symbolic",
            &[
                group(
                    "",
                    &[
                        self.include_row.upcast_ref(),
                        self.only_with_address.upcast_ref(),
                        connect_to.upcast_ref(),
                        self.port.upcast_ref(),
                    ],
                ),
                self.filter_box.clone().upcast(),
            ],
        );
        self.window.add(
            "Tree",
            "view-list-symbolic",
            &[
                explained_group(
                    "Levels",
                    "Devices are grouped by these, in any combination.",
                    &[wide_row(&self.level_box).upcast_ref()],
                ),
                group("", &[self.hide_empty.upcast_ref()]),
            ],
        );
        self.window.start_section("For all of its devices");
        let text = format!(
            "Stored in Ropewalk only and never sent to {}. Each group can have its own.",
            self.source.name()
        );
        // As it is now, not as other groups or filters would make it.
        if let Some(remote) = self.safe.library.remote(self.start.id) {
            let reach = Reach::remote(&remote, None);
            self.settings.set_reach(reach, "device");
        }
        self.settings.add_with_note(&self.window, Some(&text));
        self.window.set_info(NOT_CONNECTED);
        self.window.set_focus(&self.name);
    }

    /// Makes the fields that depend on what the server has to offer. A choice
    /// that does not exist there is dropped.
    fn show_shape(self: &Rc<Self>, shape: Shape, shown: &Server) {
        let changed = || {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(this) = weak.upgrade() {
                    this.refresh();
                }
            }
        };
        while let Some(old) = self.level_box.first_child() {
            self.level_box.remove(&old);
        }
        let levels = shape.levels.iter().map(|level| {
            let button = gtk::ToggleButton::builder()
                .label(&level.name)
                .active(shown.levels.contains(&level.key))
                .css_classes(["tag"])
                .build();
            let changed = changed();
            button.connect_toggled(move |_| changed());
            self.level_box.append(&button);
            (level.key.clone(), button)
        });
        let levels = levels.collect();
        while let Some(old) = self.filter_box.first_child() {
            self.filter_box.remove(&old);
        }
        let filters = shape.filters.iter().map(|filter| {
            let kinds = shape.kinds.iter();
            let kinds = kinds.filter(|kind| !filter.not_for.contains(&kind.key));
            let kinds: Vec<_> = kinds.map(|kind| kind.many.clone()).collect();
            let only = (!filter.not_for.is_empty()).then(|| words::list(&kinds) + " only");
            let chosen = shown.filters.chosen.get(&filter.key).cloned();
            let chosen = chosen.unwrap_or_default();
            let picker = TagPicker::new(&filter.name, only.as_deref(), chosen, changed());
            (filter.key.clone(), picker)
        });
        let filters: Vec<_> = filters.collect();
        if !filters.is_empty() {
            let rows: Vec<_> = filters.iter().map(|(_, p)| wide_row(&p.root)).collect();
            let rows: Vec<_> = rows.iter().map(|row| row.upcast_ref()).collect();
            let text = "No choice in a filter means all.";
            self.filter_box
                .append(&explained_group("Only these", text, &rows));
        }

        let kinds: Vec<_> = shape.kinds.iter().map(|kind| kind.many.clone()).collect();
        let mut includes = vec![first_upper(&words::list(&kinds))];
        includes.extend(kinds.iter().map(|kind| format!("Only {kind}")));
        let includes: Vec<_> = includes.iter().map(String::as_str).collect();
        let mut only = shape.kinds.iter();
        let only = only.position(|kind| shown.filters.kinds.contains(&kind.key));
        // Before the list changes, because that already calls `refresh`.
        self.shape.replace(shape);
        self.levels.replace(levels);
        self.filters.replace(filters);
        self.include
            .set_model(Some(&gtk::StringList::new(&includes)));
        self.include
            .set_selected(only.map_or(0, |at| at as u32 + 1));
        self.include_row.set_visible(kinds.len() > 1);
        self.offer(None);
    }

    /// Fills the filters, before connecting only with what is always the same.
    fn offer(&self, catalog: Option<&Catalog>) {
        let shape = self.shape.borrow();
        for (key, picker) in &*self.filters.borrow() {
            let fixed = shape.filter(key).map(|filter| filter.fixed.clone());
            let fixed = fixed.filter(|fixed| !fixed.is_empty());
            picker.set_all(match (fixed, catalog) {
                (Some(fixed), _) => Ok(fixed),
                (None, None) => Err(TEST_FIRST),
                (None, Some(catalog)) => catalog
                    .choices(key)
                    .ok_or("The API token has no permission to read these"),
            });
        }
    }

    fn follow_changes(self: &Rc<Self>) {
        let entries: [&gtk::Editable; 3] = [
            self.name.upcast_ref(),
            self.address.upcast_ref(),
            self.ca_file.upcast_ref(),
        ];
        for entry in entries {
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.refresh();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.token.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.disconnect();
                this.refresh();
            }
        });
        for list in [&self.include, &self.connect_to] {
            let weak = Rc::downgrade(self);
            list.connect_selected_notify(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.refresh();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.test.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.run_test();
            }
        });
    }

    fn choose_file(self: &Rc<Self>) {
        let chooser = gtk::FileDialog::builder()
            .title("Choose a certificate file")
            .build();
        let window = self.window.dialog().root().and_downcast::<gtk::Window>();
        let weak = Rc::downgrade(self);
        glib::spawn_future_local(async move {
            // An error means that nothing was chosen.
            let file: Result<gio::File, _> = chooser.open_future(window.as_ref()).await;
            let path = file.ok().and_then(|file| file.path());
            if let (Some(this), Some(path)) = (weak.upgrade(), path) {
                this.ca_file.set_text(&path.to_string_lossy());
            }
        });
    }

    // Reading the fields

    fn ca_file(&self) -> Option<String> {
        let path = self.ca_file.text().trim().to_owned();
        (!path.is_empty()).then_some(path)
    }

    fn filters(&self) -> Filters {
        let pickers = self.filters.borrow();
        let chosen = pickers.iter();
        let chosen = chosen.map(|(key, picker)| (key.clone(), picker.chosen()));
        let mut chosen: BTreeMap<_, _> = chosen.filter(|(_, chosen)| !chosen.is_empty()).collect();
        // The first entry is all kinds.
        let only = self.include.selected().checked_sub(1);
        let shape = self.shape.borrow();
        let only = only.and_then(|at| shape.kinds.get(at as usize));
        let mut kinds: BTreeSet<_> = only.map(|kind| kind.key.clone()).into_iter().collect();
        if self.catalog.borrow().is_none() {
            // Without a field so far, so they must not get lost.
            let before = &self.shown.filters;
            let unknown = before.chosen.iter();
            let unknown = unknown.filter(|(key, _)| shape.filter(key).is_none());
            chosen.extend(unknown.map(|(key, chosen)| (key.clone(), chosen.clone())));
            if shape.kinds.is_empty() {
                kinds.clone_from(&before.kinds);
            }
        }
        Filters {
            kinds,
            only_with_address: self.only_with_address.is_active(),
            chosen,
        }
    }

    /// The server as it was entered, checked or not.
    fn server(&self) -> Server {
        let sync = (self.sync.selected() as usize).checked_sub(1);
        // One that cannot be used is reported by `check`.
        let settings = self.settings.read_for_inventory(&self.name.text());
        let address = self.address.text();
        let levels = self.levels.borrow();
        let levels = levels.iter().filter(|(_, button)| button.is_active());
        let mut levels: BTreeSet<_> = levels.map(|(key, _)| key.clone()).collect();
        if self.shape.borrow().levels.is_empty() {
            levels.clone_from(&self.shown.levels);
        }
        Server {
            id: self.start.id,
            source: self.start.source.clone(),
            name: self.name.text().trim().to_owned(),
            address: inventory::tidy_address(&address).unwrap_or(address.trim().to_owned()),
            ca_file: self.ca_file(),
            // The row has no other numbers.
            port: self.port.value().clamp(1.0, 65535.0) as u16,
            connect_by_name: self.connect_to.selected() == 1,
            levels,
            hide_empty: self.hide_empty.is_active(),
            sync_minutes: sync.and_then(|at| SYNC_MINUTES.get(at)).copied(),
            filters: self.filters(),
            settings: settings.unwrap_or_else(|_| self.shown.settings.clone()),
            groups: self.start.groups.clone(),
            devices: self.start.devices.clone(),
        }
    }

    pub fn draft(&self) -> Draft {
        // A number that was typed just now counts too.
        self.port.update();
        let typed = dialogs::secret_text(self.token.upcast_ref());
        Draft {
            server: self.server(),
            token: (!typed.expose_secret().is_empty()).then_some(typed),
            allowed: self.allowed.borrow().clone(),
        }
    }

    fn is_token_typed(&self) -> bool {
        // Without copying it.
        let text = self.token.delegate().and_downcast::<gtk::Text>();
        text.is_some_and(|text| text.text_length() > 0)
    }

    /// The saved token is only for the server that it was saved with.
    fn keeps_token(&self, address: &str) -> bool {
        self.has_token && inventory::is_same_server(address, &self.start.address)
    }

    fn token(&self, address: &str) -> Result<SecretString, String> {
        if self.is_token_typed() {
            return Ok(dialogs::secret_text(self.token.upcast_ref()));
        }
        if !self.keeps_token(address) {
            return Err(self.missing_token().to_owned());
        }
        let saved = self.safe.vault.token(self.start.id);
        saved.map_err(|error| error.to_string())
    }

    fn missing_token(&self) -> &'static str {
        if self.has_token {
            TOKEN_AGAIN
        } else {
            "Enter the API token."
        }
    }

    fn is_as_saved(&self) -> bool {
        let server = self.server();
        server.address == self.start.address
            && server.ca_file == self.start.ca_file
            && self.has_token
            && !self.is_token_typed()
    }

    /// Whether it can be saved. What is only missing is no mistake.
    fn check(&self, server: &Server) -> Saving {
        let mut all = self.safe.library.servers();
        all.retain(|other| other.id != server.id);
        all.push(server.clone());
        match inventory::check_all(&all) {
            Ok(()) => (),
            Err(ServerError::NoName) => return Saving::Later("Enter a name first"),
            Err(ServerError::NoAddress) => return Saving::Later("Enter the address first"),
            Err(error) => return Saving::Wrong(self.problem(&error)),
        }
        if let Err(error) = self.settings.read_for_inventory(&server.name) {
            return Saving::Wrong(self.problem(&error.into()));
        }
        if self.is_token_typed() || self.keeps_token(&server.address) {
            Saving::Ready
        } else if self.has_token {
            Saving::Wrong(Problem {
                text: TOKEN_AGAIN.into(),
                category: SERVER,
                widget: self.token.clone().upcast(),
            })
        } else {
            Saving::Later("Enter the API token first")
        }
    }

    fn problem(&self, error: &ServerError) -> Problem {
        if let ServerError::Settings(error) = error
            && let Some(problem) = self.settings.problem(error)
        {
            return problem;
        }
        let (category, widget): (_, &gtk::Widget) = match error {
            ServerError::NoAddress | ServerError::BadAddress => (SERVER, self.address.upcast_ref()),
            ServerError::BadCaFile => (SERVER, self.ca_file.upcast_ref()),
            ServerError::NoToken | ServerError::BadToken => (SERVER, self.token.upcast_ref()),
            ServerError::BadInterval => (SYNC, self.sync.upcast_ref()),
            ServerError::BadPort => (DEVICES, self.port.upcast_ref()),
            ServerError::ManyChoices => (DEVICES, self.filter_box.upcast_ref()),
            ServerError::BadKey | ServerError::Unknown(_) => (TREE, self.level_box.upcast_ref()),
            _ => (SERVER, self.name.upcast_ref()),
        };
        Problem {
            text: error.to_string(),
            category,
            widget: widget.clone(),
        }
    }

    // Showing

    fn refresh(self: &Rc<Self>) {
        let server = self.server();
        let saving = self.check(&server);
        for row in [
            self.name.upcast_ref::<gtk::Widget>(),
            self.address.upcast_ref(),
            self.ca_file.upcast_ref(),
            self.token.upcast_ref(),
        ] {
            let is_wrong = matches!(&saving, Saving::Wrong(problem) if problem.widget == *row);
            show_error(row, is_wrong);
        }
        self.window.set_saving(saving);
        self.token.set_title(if self.keeps_token(&server.address) {
            "API token (leave empty to keep the saved one)"
        } else {
            "API token"
        });
        self.settings
            .refresh(Above::Inventory(Inherited::default()));
        self.settings.count_in(&self.window);
        let button = if needs_sync(&self.safe.library, &server, self.is_token_typed()) {
            "Save and sync"
        } else {
            "Save"
        };
        self.window.set_save_label(button);
        let tested = self.tested.borrow().clone();
        if tested.is_some_and(|tested| tested != (server.address.clone(), server.ca_file.clone())) {
            self.disconnect();
        }
        self.show_preview(&server);
    }

    /// The fields no longer belong to what was read.
    fn disconnect(&self) {
        self.stop();
        self.tested.take();
        self.catalog.take();
        self.read.take();
        self.offer(None);
        self.say_result(NOT_TESTED, false);
        self.window.set_info(NOT_CONNECTED);
    }

    pub fn stop(&self) {
        self.asking.take();
        if let Some(running) = self.running.take() {
            running.abort();
        }
        self.test.set_sensitive(true);
    }

    fn say_result(&self, text: &str, is_problem: bool) {
        self.test_row.set_subtitle(text);
        if is_problem {
            self.test_row.add_css_class("wrong");
        } else {
            self.test_row.remove_css_class("wrong");
        }
    }

    /// Counts what was read, or asks the server if the filters are different now.
    fn show_preview(self: &Rc<Self>, server: &Server) {
        let Some(catalog) = self.catalog.borrow().clone() else {
            return;
        };
        if let Some((filters, inventory)) = &*self.read.borrow()
            && filters.is_same_query(&server.filters)
        {
            let summary = inventory.view(server).summary;
            let text = words::summary(&summary);
            self.window.set_info(&format!("Matches {text}."));
            // Back to what is known already.
            if self.asking.take().is_some()
                && let Some(running) = self.running.take()
            {
                running.abort();
            }
            return;
        }
        let asking = self.asking.borrow().clone();
        if asking.is_some_and(|filters| filters.is_same_query(&server.filters)) {
            return;
        }
        self.stop();
        self.asking.replace(Some(server.filters.clone()));
        self.window.set_info("Counting…");
        let (weak, server) = (Rc::downgrade(self), server.clone());
        let work = async move {
            glib::timeout_future(PATIENCE).await;
            let Some(this) = weak.upgrade() else { return };
            let result = match this.token(&server.address) {
                Ok(token) => {
                    let sources = this.safe.library.sources.clone();
                    let answer = sources.preview(server.clone(), token, catalog).await;
                    answer.map_err(|error| error.to_string())
                }
                Err(problem) => Err(problem),
            };
            this.asking.take();
            this.running.take();
            match result {
                Ok(inventory) => {
                    this.read.replace(Some((server.filters, inventory)));
                    this.refresh();
                }
                Err(problem) => this.window.set_info(&problem),
            }
        };
        self.running.replace(Some(glib::spawn_future_local(work)));
    }

    // Testing

    fn run_test(self: &Rc<Self>) {
        self.disconnect();
        let server = self.server();
        if let Err(error) = inventory::tidy_address(&server.address) {
            self.say_result(&error.to_string(), true);
            return;
        }
        let token = match self.token(&server.address) {
            Ok(token) => token,
            Err(problem) => {
                self.say_result(&problem, true);
                return;
            }
        };
        self.test.set_sensitive(false);
        let this = self.clone();
        let work = async move {
            let is_allowed =
                this.is_same_address(&server.address) || this.allow(&server.address).await;
            let result = if is_allowed {
                this.say_result("Connecting…", false);
                let sources = this.safe.library.sources.clone();
                Some(sources.catalog(server.clone(), token).await)
            } else {
                None
            };
            this.running.take();
            this.test.set_sensitive(true);
            if let Some(result) = result {
                this.tested_with(&server, result);
            }
        };
        self.running.replace(Some(glib::spawn_future_local(work)));
    }

    fn tested_with(self: &Rc<Self>, server: &Server, result: Result<Catalog, ReadError>) {
        let catalog = match result {
            Ok(catalog) => catalog,
            Err(error) => {
                self.say_result(&error.to_string(), true);
                return;
            }
        };
        let text = format!("Connected to {} {}.", self.source.name(), catalog.version);
        self.say_result(&text, false);
        // Some sources only know after connecting what there is.
        if *self.shape.borrow() != catalog.shape {
            self.show_shape(catalog.shape.clone(), &self.server());
        }
        self.offer(Some(&catalog));
        self.tested
            .replace(Some((server.address.clone(), server.ca_file.clone())));
        self.catalog.replace(Some(catalog.into()));
        self.refresh();
    }

    /// Asks before the token is sent without encryption, once for an address.
    pub async fn allow(&self, address: &str) -> bool {
        if !inventory::is_unencrypted(address) || self.allowed.borrow().as_deref() == Some(address)
        {
            return true;
        }
        let body = format!(
            "The connection to {address} is not encrypted. Others on the network can read the API \
             token and use it. Use https:// if {} offers it.",
            self.source.name()
        );
        let dialog = dialogs::confirm("Send the token without encryption?", &body, "Send", || {});
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some(CANCEL));
        let is_allowed = self.safe.ask_while_open(dialog, true).await == CONTINUE;
        if is_allowed {
            self.allowed.replace(Some(address.to_owned()));
        }
        is_allowed
    }

    /// Whether this address was used before, with or without encryption.
    pub fn is_same_address(&self, address: &str) -> bool {
        self.has_token && self.start.address == address
    }
}
