//! The dialog for one server of any source, see `design/netbox-server.png`. What
//! can be chosen comes from the [`Shape`] of the server.

use std::cell::{Cell, RefCell};
use std::collections::{BTreeMap, BTreeSet};
use std::rc::{Rc, Weak};
use std::sync::Arc;
use std::time::Duration;

use adw::prelude::*;
use gtk::{gio, glib};
use ropewalk_core::inventory::{
    self, Catalog, Filters, Inventory, ReadError, SYNC_MINUTES, Server, ServerError, Shape, Source,
};
use secrecy::{ExposeSecret, SecretString};

use crate::dialogs::{self, CANCEL, CONTINUE};
use crate::edit_dialog::{drop_down, entry, error_label, grid_row, note, read_port};
use crate::inventories::needs_sync;
use crate::safe::Safe;
use crate::settings_fields::{Above, Inherited, Purpose, SettingsFields};
use crate::tag_picker::TagPicker;
use crate::words;
use crate::wrap::wrap_box;

/// Time without a change before the server is asked again.
const PATIENCE: Duration = Duration::from_millis(400);
const NOT_CONNECTED: &str = "Test the connection to see what matches.";
const TEST_FIRST: &str = "Test the connection first";
const TOKEN_AGAIN: &str = "The address has changed. Enter the API token again, so that the saved one only goes to the \
     server it was entered for.";

/// What the user has entered, and where the connection was allowed without
/// encryption.
pub struct Draft {
    pub server: Server,
    pub token: Option<SecretString>,
    pub allowed: Option<String>,
}

pub struct ServerDialog {
    pub dialog: adw::AlertDialog,
    safe: Rc<Safe>,
    source: Arc<dyn Source>,
    start: Server,
    /// What was set when the dialog was opened.
    shown: Server,
    /// Whether the vault has a token for it.
    has_token: bool,
    name: gtk::Entry,
    address: gtk::Entry,
    token: gtk::PasswordEntry,
    ca_file: gtk::Entry,
    port: gtk::Entry,
    connect_to: gtk::DropDown,
    include: gtk::DropDown,
    include_label: gtk::Label,
    only_with_address: gtk::CheckButton,
    hide_empty: gtk::CheckButton,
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
    test_result: gtk::Label,
    preview: gtk::Label,
    error: gtk::Label,
    touched: Cell<bool>,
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

fn label(text: &str, space: i32) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .margin_top(space)
        .build()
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
        let dialog = adw::AlertDialog::new(Some(&heading), None);
        dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Save and sync")]);
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(CONTINUE));
        dialog.set_close_response(CANCEL);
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
            let check = |text: &str, active| {
                let button = gtk::CheckButton::builder()
                    .label(text)
                    .active(active)
                    .build();
                let changed = changed();
                button.connect_toggled(move |_| changed());
                button
            };
            Self {
                dialog,
                safe: safe.clone(),
                source,
                has_token: safe.vault.token(start.id).is_ok(),
                name: entry(&start.name),
                address: entry(&start.address),
                token: gtk::PasswordEntry::builder()
                    .activates_default(true)
                    .show_peek_icon(true)
                    .hexpand(true)
                    .build(),
                ca_file: entry(start.ca_file.as_deref().unwrap_or_default()),
                port: entry(&start.port.to_string()),
                connect_to: drop_down(&["Primary IP address", "Device name"]),
                include: drop_down(&[]),
                include_label: label("Include", 6),
                only_with_address: check(
                    "Only with a primary IP address",
                    start.filters.only_with_address,
                ),
                hide_empty: check("Hide empty groups", start.hide_empty),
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
                filter_box: gtk::Box::new(gtk::Orientation::Vertical, 4),
                test: gtk::Button::with_label("Test connection"),
                test_result: note(""),
                preview: gtk::Label::builder()
                    .label(NOT_CONNECTED)
                    .xalign(0.0)
                    .wrap(true)
                    .css_classes(["preview"])
                    .build(),
                error: error_label(),
                touched: Cell::default(),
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
        if this.has_token {
            this.token
                .set_placeholder_text(Some("Leave empty to keep the saved one"));
        }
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
        let example = format!("https://{}.example.net", self.source.key());
        self.address.set_placeholder_text(Some(&example));
        self.ca_file
            .set_placeholder_text(Some("Only for an own certificate authority"));
        self.connect_to.set_selected(shown.connect_by_name.into());

        let column = || {
            gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .spacing(4)
                .width_request(330)
                .hexpand(true)
                .valign(gtk::Align::Start)
                .build()
        };
        let field = |column: &gtk::Box, text: &str, widget: &gtk::Widget, target: &gtk::Widget| {
            let label = label(text, 6);
            label.set_mnemonic_widget(Some(target));
            column.append(&label);
            column.append(widget);
        };
        let left = column();
        for (text, widget) in [
            ("Name", self.name.upcast_ref::<gtk::Widget>()),
            ("Address", self.address.upcast_ref()),
            ("API token", self.token.upcast_ref()),
        ] {
            field(&left, text, widget, widget);
        }
        left.append(&note(
            "The token is stored in the vault. One without write permission is enough: Ropewalk \
             only reads.",
        ));
        let choose = gtk::Button::with_label("Choose…");
        let weak = Rc::downgrade(self);
        choose.connect_clicked(move |_| {
            if let Some(this) = weak.upgrade() {
                this.choose_file();
            }
        });
        let file = gtk::Box::builder().spacing(6).build();
        file.append(&self.ca_file);
        file.append(&choose);
        field(
            &left,
            "Certificate file",
            file.upcast_ref(),
            self.ca_file.upcast_ref(),
        );
        self.test.set_halign(gtk::Align::Start);
        self.test.set_margin_top(8);
        left.append(&self.test);
        left.append(&self.test_result);
        for (text, widget) in [
            ("Connect to", self.connect_to.upcast_ref::<gtk::Widget>()),
            ("SSH port", self.port.upcast_ref()),
            ("Sync", self.sync.upcast_ref()),
        ] {
            field(&left, text, widget, widget);
        }
        left.append(&note(
            "Ropewalk syncs by itself only while the vault is open, because it needs the token.",
        ));
        let title = label("For all of its devices", 10);
        title.add_css_class("heading");
        left.append(&title);
        left.append(&note(&format!(
            "Stored in Ropewalk only and never sent to {}. Each group can have its own.",
            self.source.name()
        )));
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(6)
            .margin_top(4)
            .build();
        for (row, (text, widget)) in (0..).zip(self.settings.rows()) {
            grid_row(&grid, row, text, &widget);
        }
        left.append(&grid);

        let right = column();
        self.include_label.set_mnemonic_widget(Some(&self.include));
        right.append(&self.include_label);
        right.append(&self.include);
        right.append(&self.only_with_address);
        right.append(&self.hide_empty);
        right.append(&label("Tree levels, in any combination", 6));
        right.append(&self.level_box);
        let title = label("Only these", 10);
        title.add_css_class("heading");
        right.append(&title);
        right.append(&note("No choice in a filter means all."));
        right.append(&self.filter_box);

        // The window is never too narrow for both.
        let columns = gtk::Box::builder().spacing(24).build();
        columns.append(&left);
        columns.append(&right);
        columns.set_margin_start(2);
        columns.set_margin_end(12);
        let fields = gtk::ScrolledWindow::builder()
            .child(&columns)
            .hscrollbar_policy(gtk::PolicyType::Never)
            .propagate_natural_height(true)
            .propagate_natural_width(true)
            .min_content_height(120)
            .vexpand(true)
            .build();
        let all = gtk::Box::new(gtk::Orientation::Vertical, 10);
        all.append(&self.preview);
        all.append(&fields);
        all.append(&self.error);
        self.dialog.set_extra_child(Some(&all));
        self.dialog.set_focus(Some(&self.name));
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
            self.filter_box.append(&picker.root);
            (filter.key.clone(), picker)
        });
        let filters = filters.collect();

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
        for widget in [
            self.include.upcast_ref::<gtk::Widget>(),
            self.include_label.upcast_ref(),
        ] {
            widget.set_visible(kinds.len() > 1);
        }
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
        let entries: [&gtk::Editable; 4] = [
            self.name.upcast_ref(),
            self.address.upcast_ref(),
            self.ca_file.upcast_ref(),
            self.port.upcast_ref(),
        ];
        for entry in entries {
            let weak = Rc::downgrade(self);
            entry.connect_changed(move |_| {
                if let Some(this) = weak.upgrade() {
                    this.touched.set(true);
                    this.refresh();
                }
            });
        }
        let weak = Rc::downgrade(self);
        self.token.connect_changed(move |_| {
            if let Some(this) = weak.upgrade() {
                this.touched.set(true);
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
        let window = self.dialog.root().and_downcast::<gtk::Window>();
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
            port: read_port(&self.port).unwrap_or(0),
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

    fn check(&self) -> Result<(), String> {
        let server = self.server();
        let mut all = self.safe.library.servers();
        all.retain(|other| other.id != server.id);
        all.push(server.clone());
        inventory::check_all(&all).map_err(|error| error.to_string())?;
        let settings = self.settings.read_for_inventory(&server.name);
        settings.map_err(|error| error.to_string())?;
        if self.is_token_typed() || self.keeps_token(&server.address) {
            Ok(())
        } else {
            Err(self.missing_token().to_owned())
        }
    }

    // Showing

    fn refresh(self: &Rc<Self>) {
        let result = self.check();
        self.dialog.set_response_enabled(CONTINUE, result.is_ok());
        let text = match result {
            // Missing things are only pointed out once something was typed.
            Err(error) if self.touched.get() && error != ServerError::NoName.to_string() => error,
            _ => String::new(),
        };
        self.error.set_visible(!text.is_empty());
        self.error.set_label(&text);

        self.settings
            .refresh(Above::Inventory(Inherited::default()));
        let server = self.server();
        let button = if needs_sync(&self.safe.library, &server, self.is_token_typed()) {
            "Save and sync"
        } else {
            "Save"
        };
        self.dialog.set_response_label(CONTINUE, button);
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
        self.say_result("", false);
        self.preview.set_label(NOT_CONNECTED);
    }

    pub fn stop(&self) {
        self.asking.take();
        if let Some(running) = self.running.take() {
            running.abort();
        }
        self.test.set_sensitive(true);
    }

    fn say_result(&self, text: &str, is_problem: bool) {
        self.test_result.set_label(text);
        self.test_result.set_visible(!text.is_empty());
        let class = if is_problem { "error" } else { "secondary" };
        self.test_result.set_css_classes(&[class]);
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
            self.preview.set_label(&format!("Matches {text}."));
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
        self.preview.set_label("Counting…");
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
                Err(problem) => this.preview.set_label(&problem),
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
                self.touched.set(true);
                self.refresh();
                // Not twice, if it is shown below already.
                if self.error.label() != problem {
                    self.say_result(&problem, true);
                }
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
