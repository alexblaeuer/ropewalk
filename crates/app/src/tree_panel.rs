//! The left side: search, tree, and what applies to the selected item.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use ropewalk_core::bulk::BulkEdit;
use ropewalk_core::chain::Chain;
use ropewalk_core::inventory::{Content, CopyPlan, Remote, Server};
use ropewalk_core::rows::{self, ConnectionId, Row, RowId};
use ropewalk_core::settings::{Field, Jump, Label, Login, Settings};
use ropewalk_core::storage::WindowState;
use ropewalk_core::template::Template;
use ropewalk_core::tree::{Id, Item, Kind, Place, TreeError};

use crate::library::{self, Library, Notice};
use crate::pane::{Pane, Source};
use crate::side_split::SideSplit;
use crate::tree_view::{Entry, ROW_HEIGHT, Request, SECTION_SPACE, Section, TreeView};
use crate::workspace::Workspace;
use crate::wrap::wrap_box;
use crate::{
    bulk_dialog, copy_dialog, dialogs, edit_dialog, icons, inventories, remote_dialog,
    settings_hierarchy, shortcuts, templates, window, words,
};

/// Dragging the edge changes the width many times. Only the result is saved.
const SAVE_LOOKS_AFTER: Duration = Duration::from_millis(500);

/// How much of the name of a folder is shown beside a value.
const MAX_ORIGIN_CHARS: usize = 18;

/// Gets the names of the actions that are possible now.
type Possible = Box<dyn Fn(&[&'static str])>;

pub struct TreePanel {
    /// Tree and sessions side by side.
    pub split: SideSplit,
    view: Rc<TreeView>,
    search: gtk::SearchEntry,
    problem: gtk::Box,
    problem_text: gtk::Label,
    hint: gtk::Label,
    details: gtk::Box,
    menu: gtk::PopoverMenu,
    workspace: Rc<Workspace>,
    library: Rc<Library>,
    looks: RefCell<WindowState>,
    saving_looks: RefCell<Option<glib::SourceId>>,
    /// The saved looks are known, so that new ones may replace them.
    loaded: Cell<bool>,
    possible: Possible,
}

impl TreePanel {
    pub fn new(
        workspace: &Rc<Workspace>,
        library: &Rc<Library>,
        possible: impl Fn(&[&'static str]) + 'static,
    ) -> Rc<Self> {
        let search = gtk::SearchEntry::builder()
            .placeholder_text("Search name or host")
            .hexpand(true)
            .build();
        search.set_width_chars(8);
        let new_connection =
            icon_button(&icons::new_connection(), "New connection", "new-connection");
        let new_folder = icon_button(&icons::new_folder(), "New folder", "new-folder");
        let top = gtk::Box::builder()
            .spacing(6)
            .css_classes(["search-row"])
            .build();
        top.append(&search);
        top.append(&new_connection);
        top.append(&new_folder);

        let problem_text = text_label("");
        let again = gtk::Button::builder()
            .label("Load again")
            .action_name("win.reload")
            .halign(gtk::Align::Start)
            .build();
        let problem = vertical(6, "problem-box");
        problem.set_visible(false);
        problem.append(&problem_text);
        problem.append(&again);

        let hint = gtk::Label::builder()
            .wrap(true)
            .justify(gtk::Justification::Center)
            .valign(gtk::Align::Start)
            .margin_top(56)
            .margin_start(16)
            .margin_end(16)
            .can_target(false)
            .css_classes(["secondary"])
            .build();
        let details = vertical(3, "details");
        let menu = gtk::PopoverMenu::from_model(gtk::gio::MenuModel::NONE);
        menu.set_has_arrow(false);
        menu.set_halign(gtk::Align::Start);

        let panel = Rc::new_cyclic(|weak: &std::rc::Weak<Self>| {
            let this = weak.clone();
            let view = TreeView::new(move |request| {
                if let Some(panel) = this.upgrade() {
                    panel.handle(request);
                }
            });
            let list = gtk::Overlay::builder().child(&view.root).build();
            list.add_overlay(&hint);
            let side = vertical(0, "side-panel");
            side.append(&top);
            side.append(&problem);
            side.append(&list);
            side.append(&details);
            menu.set_parent(&side);
            let this = weak.clone();
            let split = SideSplit::new(&side, &workspace.area, move |width| {
                if let Some(panel) = this.upgrade() {
                    panel.looks.borrow_mut().tree_width = Some(width);
                    panel.save_looks_soon();
                }
            });
            Self {
                split,
                view,
                search,
                problem,
                problem_text,
                hint,
                details,
                menu,
                workspace: workspace.clone(),
                library: library.clone(),
                looks: RefCell::default(),
                saving_looks: RefCell::default(),
                loaded: Cell::default(),
                possible: Box::new(possible),
            }
        });
        panel.connect_search();
        panel.connect_menu_closed();
        let weak = Rc::downgrade(&panel);
        library.on_notice(move |notice| {
            let Some(panel) = weak.upgrade() else { return };
            // This refreshes the tree as well.
            panel.workspace.refresh_looks();
            if let Notice::TemplatesNotSaved(error) = &notice {
                let dialog = dialogs::problem(templates::NOT_SAVED, &error.to_string());
                panel.workspace.dialogs.show_over(dialog);
            }
            if let Notice::ServersNotSaved(error) = &notice {
                let heading = "The inventory servers were not saved";
                let dialog = dialogs::problem(heading, &error.to_string());
                panel.workspace.dialogs.show_over(dialog);
            }
            if let Notice::NotSaved(error) = notice {
                panel.show_result("The last change was not saved.");
                let weak = weak.clone();
                panel
                    .workspace
                    .dialogs
                    .show(dialogs::not_saved(&error.to_string(), move || {
                        if let Some(panel) = weak.upgrade() {
                            panel.reload();
                        }
                    }));
            }
        });
        let weak = Rc::downgrade(&panel);
        workspace.on_focus_tree(move || {
            if let Some(panel) = weak.upgrade() {
                panel.focus();
            }
        });
        let weak = Rc::downgrade(&panel);
        workspace.on_save_pane(move |pane| {
            if let Some(panel) = weak.upgrade() {
                panel.save_pane(pane);
            }
        });
        panel
    }

    // Reading and saving

    pub async fn load(self: &Rc<Self>) {
        match self.library.storage.load_window().await {
            Ok(looks) => {
                if let Some(width) = looks.tree_width {
                    self.split.set_side_width(width);
                }
                self.looks.replace(looks);
                self.loaded.set(true);
            }
            Err(error) => self.workspace.status.show(&error.to_string()),
        }
        self.library.load().await;
        for (heading, problem) in [
            (
                "The highlight sets cannot be used",
                self.library.highlight_problem(),
            ),
            (templates::UNUSABLE, self.library.template_problem()),
            (inventories::UNUSABLE, self.library.server_problem()),
        ] {
            if let Some(problem) = problem {
                let dialog = dialogs::problem(heading, &problem);
                self.workspace.dialogs.show(dialog);
            }
        }
    }

    /// Gives the window the size it had last time, and remembers changes. To be
    /// called after loading and before the window is shown.
    pub fn restore_window(self: &Rc<Self>, window: &adw::ApplicationWindow) {
        {
            let looks = self.looks.borrow();
            let size = |saved: Option<u32>| saved.and_then(|size| i32::try_from(size).ok());
            if let (Some(width), Some(height)) = (size(looks.width), size(looks.height)) {
                window.set_default_size(width, height);
            }
            window.set_maximized(looks.maximized);
        }
        // While the window is maximized, GTK keeps the size from before in the
        // default size.
        for property in ["default-width", "default-height", "maximized"] {
            let weak = Rc::downgrade(self);
            window.connect_notify_local(Some(property), move |window, _| {
                if let Some(panel) = weak.upgrade() {
                    panel.remember_window(window);
                }
            });
        }
    }

    fn remember_window(self: &Rc<Self>, window: &adw::ApplicationWindow) {
        let (width, height) = window.default_size();
        {
            let mut looks = self.looks.borrow_mut();
            if let (Ok(width @ 1..), Ok(height @ 1..)) =
                (u32::try_from(width), u32::try_from(height))
            {
                looks.width = Some(width);
                looks.height = Some(height);
            }
            looks.maximized = window.is_maximized();
        }
        self.save_looks_soon();
    }

    pub fn reload(self: &Rc<Self>) {
        let panel = self.clone();
        glib::spawn_future_local(async move {
            panel.library.load().await;
            // The button that was clicked may be gone.
            if !panel.workspace.dialogs.is_busy() {
                panel.focus();
            }
        });
    }

    fn save_looks_soon(self: &Rc<Self>) {
        if !self.loaded.get() {
            return;
        }
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(SAVE_LOOKS_AFTER, move || {
            let Some(panel) = weak.upgrade() else { return };
            panel.saving_looks.take();
            glib::spawn_future_local(async move { panel.save_looks().await });
        });
        if let Some(old) = self.saving_looks.replace(Some(timer)) {
            old.remove();
        }
    }

    async fn save_looks(&self) {
        let looks = self.looks.borrow().clone();
        if let Err(error) = self.library.storage.save_window(looks).await {
            self.workspace.status.show(&error.to_string());
        }
    }

    /// Before the program ends.
    pub async fn save_all(&self) {
        let waiting = self.saving_looks.take();
        if let Some(timer) = waiting {
            timer.remove();
            self.save_looks().await;
        }
        self.library.saved().await;
    }

    // Showing

    pub fn focus(&self) {
        self.view.focus();
    }

    /// Whether a row has the keyboard, not the search above.
    pub fn has_focus(&self) -> bool {
        self.view.has_focus()
    }

    fn connect_search(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.search.connect_search_changed(move |_| {
            if let Some(panel) = weak.upgrade() {
                panel.refresh();
            }
        });
        let weak = Rc::downgrade(self);
        self.search.connect_stop_search(move |search| {
            search.set_text("");
            if let Some(panel) = weak.upgrade() {
                panel.focus();
            }
        });
        // Down or Enter goes to the results.
        let keys = gtk::EventControllerKey::new();
        keys.set_propagation_phase(gtk::PropagationPhase::Capture);
        let weak = Rc::downgrade(self);
        keys.connect_key_pressed(move |_, key, _, _| {
            use gdk::Key;
            let Some(panel) = weak.upgrade() else {
                return glib::Propagation::Proceed;
            };
            if !matches!(key, Key::Down | Key::Return | Key::KP_Enter) {
                return glib::Propagation::Proceed;
            }
            panel.refresh();
            panel.select_first_match();
            panel.focus();
            glib::Propagation::Stop
        });
        self.search.add_controller(keys);
    }

    fn rows(&self) -> Vec<Row> {
        let looks = self.looks.borrow();
        rows::rows(
            &self.library.tree(),
            &looks.open_folders,
            &self.search.text(),
        )
    }

    fn is_searching(&self) -> bool {
        !self.search.text().trim().is_empty()
    }

    /// The rows of each inventory server, without those of closed sections.
    fn remote_rows(&self) -> Vec<(Arc<Remote>, bool, Vec<Row>)> {
        let tree = self.library.tree();
        let (origins, search) = (tree.origins(), self.search.text());
        let looks = self.looks.borrow();
        let remotes = self.library.remotes().into_iter();
        let with_rows = remotes.map(|remote| {
            let open = self.is_searching() || !looks.closed_servers.contains(&remote.server.id);
            let rows = if open {
                rows::remote_rows(&remote, &looks.open_groups, &origins, &search)
            } else {
                Vec::new()
            };
            (remote, open, rows)
        });
        with_rows.collect()
    }

    /// The heading of an inventory server.
    fn section(&self, remote: &Remote, open: bool) -> Section {
        let sync = self.library.sync_state(remote.server.id);
        let read_at = remote.state.as_ref().map(|state| state.read_at);
        let time = read_at.map(|at| words::short_time(at, library::now()));
        Section {
            server: Some(remote.server.id),
            name: remote.server.name.clone(),
            open,
            info: match (sync.is_reading, time, sync.problem) {
                (true, _, _) => "syncing…".into(),
                (false, None, _) => "not synced".into(),
                (false, Some(time), None) => format!("synced {time}"),
                (false, Some(time), Some(_)) => format!("failed, state of {time}"),
            },
            own: remote.server.settings.own_fields(),
        }
    }

    fn select_first_match(&self) {
        let mut rows = self.rows();
        rows.extend(self.remote_rows().into_iter().flat_map(|(_, _, rows)| rows));
        let connection = rows.iter().find(|row| row.folder.is_none());
        if let Some(row) = connection.or(rows.first()) {
            self.view.select(std::slice::from_ref(&row.id));
        }
    }

    pub fn refresh(&self) {
        let tree = self.library.tree();
        let problem = self.library.problem();
        self.problem.set_visible(problem.is_some());
        self.problem_text
            .set_label(problem.as_deref().unwrap_or_default());

        let searching = self.is_searching();
        let open = searching || !self.looks.borrow().local_closed;
        let (rows, servers) = (self.rows(), self.remote_rows());
        let is_empty = rows.is_empty() && servers.iter().all(|(_, _, rows)| rows.is_empty());
        self.hint
            .set_visible(problem.is_none() && is_empty && (searching || servers.is_empty()));
        self.hint.set_label(if searching {
            "Nothing found."
        } else {
            "No connections yet. Add the first one with “New connection”, \
             the screen with a plus sign at the top."
        });
        // Below the headings.
        let headings = i32::try_from(servers.len()).unwrap_or(0) + 1;
        self.hint
            .set_margin_top(32 + (ROW_HEIGHT + SECTION_SPACE) * headings);
        let sessions = self.workspace.open_counts();
        let item = |row: Row| {
            let id = match &row.id {
                RowId::Local(id) => Some(ConnectionId::Local(*id)),
                RowId::Device(device) => Some(ConnectionId::Device(device.clone())),
                RowId::Section(_) | RowId::Group(_) => None,
            };
            let count = id.and_then(|id| sessions.get(&id).copied());
            Entry::Item {
                sessions: count.unwrap_or_default(),
                row,
            }
        };
        let mut entries = vec![Entry::Section(Section {
            server: None,
            name: "Local".into(),
            open,
            info: String::new(),
            own: Vec::new(),
        })];
        entries.extend(rows.into_iter().filter(|_| open).map(item));
        for (remote, open, rows) in servers {
            entries.push(Entry::Section(self.section(&remote, open)));
            entries.extend(rows.into_iter().map(item));
        }
        self.view.update(tree, problem.is_none(), &entries);
        self.show_selection();
    }

    /// The selected items of the local tree. With anything else among them, there
    /// are none, so that nothing is done to only a part of the selection.
    fn selected_local(&self) -> Vec<Id> {
        let selected = self.view.selected();
        let local: Vec<_> = selected.iter().filter_map(RowId::local).collect();
        if local.len() == selected.len() {
            local
        } else {
            Vec::new()
        }
    }

    /// Everything that can be opened among the selected items and in the
    /// selected folders, and how many devices have no address for that.
    fn selected_connections(&self) -> (Vec<ConnectionId>, usize) {
        let selected = self.view.selected();
        let local: Vec<_> = selected.iter().filter_map(RowId::local).collect();
        let local = self.library.tree().connections(&local).into_iter();
        let mut found: Vec<_> = local.map(ConnectionId::Local).collect();
        let mut without_address = 0;
        for remote in self.library.remotes() {
            let items: Vec<_> = selected
                .iter()
                .filter_map(|id| id.find_in(&remote))
                .collect();
            for at in remote.devices(&items) {
                match remote.device_ref(at).filter(|_| remote.host(at).is_some()) {
                    Some(device) => found.push(ConnectionId::Device(device)),
                    None => without_address += 1,
                }
            }
        }
        (found, without_address)
    }

    /// The server that is selected, or has everything that is selected.
    fn selected_server(&self) -> Option<Arc<Remote>> {
        let selected = self.view.selected();
        let id = selected.first()?.server()?;
        let is_only = selected.iter().all(|other| other.server() == Some(id));
        self.library.remote(id).filter(|_| is_only)
    }

    /// Details and possible actions for what is selected.
    fn show_selection(&self) {
        let selected = self.view.selected();
        let tree = self.library.tree();
        let local = self.selected_local();
        let (connections, _) = self.selected_connections();
        let has_problem = self.library.problem().is_some();
        let is_section = |id: &RowId| matches!(id, RowId::Section(_));
        let can_copy = !selected.is_empty()
            && selected
                .iter()
                .all(|id| id.server().is_some() && !is_section(id));
        let mut possible = vec!["expand-all", "collapse-all", "reload"];
        if !has_problem {
            possible.extend(["new-connection", "new-folder"]);
            if !local.is_empty() {
                possible.extend(["duplicate", "delete", "edit-selected"]);
            }
            if can_copy {
                possible.push("copy-to-local");
            }
        }
        if let [RowId::Section(Some(_)) | RowId::Group(_) | RowId::Device(_)] = selected[..] {
            possible.push("edit-selected");
        }
        if self.selected_chain().is_some() {
            possible.push("settings-hierarchy");
        }
        if !self.library.remotes().is_empty() {
            possible.push("sync-now");
        }
        if self.selected_server().is_some() {
            possible.push("sync-server");
        }
        if let [id] = local[..]
            && !tree.is_folder(id)
        {
            possible.push("save-as-template");
        }
        if !connections.is_empty() {
            possible.extend(["open-selected", "open-in-split"]);
        }
        if self.library.can_undo() {
            possible.push("undo");
        }
        if self.library.can_redo() {
            possible.push("redo");
        }
        (self.possible)(&possible);

        while let Some(child) = self.details.first_child() {
            self.details.remove(&child);
        }
        match &selected[..] {
            [] => self.add_detail("Select a connection to see its details.", "secondary"),
            [RowId::Local(id)] => self.show_local(*id),
            [id] => {
                let remote = id.server().and_then(|server| self.library.remote(server));
                let Some(remote) = remote else { return };
                match id.find_in(&remote) {
                    Some(at) => self.show_remote(&remote, at),
                    None => self.show_server(&remote),
                }
            }
            _ => {
                self.add_detail(&format!("{} items selected", selected.len()), "title");
                self.add_detail(&words::count(connections.len(), "connection"), "secondary");
                let second = if can_copy {
                    ("Copy…", "win.copy-to-local")
                } else {
                    ("Edit", "win.edit-selected")
                };
                self.add_buttons(&[("Open all", "win.open-selected"), second]);
            }
        }
    }

    fn add_detail(&self, text: &str, class: &str) {
        let label = text_label(text);
        if !class.is_empty() {
            label.add_css_class(class);
        }
        self.details.append(&label);
    }

    /// The first one is the main one.
    fn add_buttons(&self, buttons: &[(&str, &str)]) {
        // In two lines if the tree is narrow.
        let row = wrap_box();
        row.set_margin_top(4);
        let is_device = matches!(self.view.selected()[..], [RowId::Device(_)]);
        let nothing_to_open = self.selected_connections().0.is_empty();
        for (number, (label, action)) in buttons.iter().enumerate() {
            let name = action.trim_start_matches("win.");
            let help = match name {
                "open-selected" | "open-in-split" if nothing_to_open => {
                    "There is no connection with an address to open".to_owned()
                }
                // The device or group itself belongs to the server and cannot be
                // changed.
                "edit-selected" if is_device => {
                    shortcuts::with_keys("Change the settings for this device in Ropewalk", name)
                }
                "edit-selected" if *label == "Settings" => {
                    shortcuts::with_keys("Change the settings for all devices inside", name)
                }
                "open-selected" if *label == "Open all" => {
                    shortcuts::with_keys("Open each connection in its own tab", name)
                }
                _ => match help_for(name) {
                    "" => String::new(),
                    help => shortcuts::with_keys(help, name),
                },
            };
            let button = gtk::Button::builder()
                .label(*label)
                .action_name(*action)
                .focus_on_click(false)
                .build();
            button.set_tooltip_text(Some(&help).filter(|help| !help.is_empty()).map(|h| &**h));
            if number == 0 {
                button.add_css_class("suggested-action");
            }
            row.append(&button);
        }
        self.details.append(&row);
    }

    /// The settings that matter most, each with where it comes from: login and
    /// logging always, the others if there are any.
    fn add_settings(&self, chain: &Chain) {
        let safe = &self.workspace.safe;
        for field in Field::ALL {
            let applied = chain.applied(field);
            let is_shown = match field {
                Field::Login | Field::Logging => true,
                // "None" on the entry itself stops what is set above.
                Field::Jump => {
                    let host = applied.and_then(|s| s.jump).and_then(Jump::host);
                    chain.is_own(field) || host.is_some()
                }
                Field::Algorithms => applied
                    .and_then(|s| s.algorithms.as_ref())
                    .is_some_and(|algorithms| !algorithms.is_secure()),
                Field::Label => applied
                    .and_then(|s| s.label.as_ref())
                    .is_some_and(|label| *label != Label::None),
                Field::Commands => applied
                    .and_then(|s| s.commands.as_ref())
                    .is_some_and(|commands| commands.off),
                Field::Colors | Field::Highlight => false,
            };
            if !is_shown {
                continue;
            }
            let value = settings_hierarchy::value(chain, field, safe);
            let value = text_label(&format!("{}: {value}", words::field(field)));
            value.set_hexpand(true);
            let origin = settings_hierarchy::origin(chain, field);
            // Keeps its place beside a long value, which gets more lines.
            let chars = origin.chars().count().min(MAX_ORIGIN_CHARS) as i32;
            let origin = gtk::Label::builder()
                .label(origin)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                // Most letters are narrower than what GTK counts with.
                .width_chars(chars * 3 / 4)
                .max_width_chars(chars)
                .xalign(1.0)
                .valign(gtk::Align::Start)
                .css_classes([if chain.is_own(field) {
                    "own"
                } else {
                    "secondary"
                }])
                .build();
            if let Some(at) = chain.origin(field).filter(|_| !chain.is_own(field)) {
                origin.set_tooltip_text(Some(&format!("Set in {}", chain.path(at))));
            }
            let line = gtk::Box::builder().spacing(8).build();
            line.append(&value);
            line.append(&origin);
            self.details.append(&line);
        }
        let own = chain.own().map(Settings::own_fields).unwrap_or_default();
        let count = text_label(&match own.len() {
            0 => "Nothing set here".to_owned(),
            count => format!("{count} set here"),
        });
        count.set_hexpand(true);
        count.set_tooltip_text(words::set_here(&own).as_deref());
        let button = gtk::Button::builder()
            .label("Settings hierarchy…")
            .action_name("win.settings-hierarchy")
            .tooltip_text(shortcuts::with_keys(
                "Show every setting and where it comes from",
                "settings-hierarchy",
            ))
            .focus_on_click(false)
            .css_classes(["compact"])
            .build();
        let line = gtk::Box::builder()
            .spacing(6)
            .css_classes(["own-settings"])
            .build();
        if !own.is_empty() {
            let icon = gtk::DrawingArea::new();
            icons::prepare(&icon);
            icons::draw_sliders(&icon);
            icon.add_css_class("own-mark");
            line.append(&icon);
        }
        line.append(&count);
        line.append(&button);
        self.details.append(&line);
    }

    fn show_local(&self, id: Id) {
        let tree = self.library.tree();
        let Some(item) = tree.get(id) else { return };
        self.add_detail(&item.name, "title");
        let path = tree.path(id);
        if !path.is_empty() {
            self.add_detail(&path.join(" / "), "secondary");
        }
        match &item.kind {
            Kind::Folder => {
                let count = tree.connections(&[id]).len();
                self.add_detail(&words::count(count, "connection"), "secondary");
            }
            Kind::Connection { host, port, .. } => {
                self.add_detail(&words::address(host, *port), "monospace");
            }
        }
        if let Some(chain) = Chain::local(&tree, id) {
            self.add_settings(&chain);
        }
        if item.is_folder() {
            self.add_buttons(&[
                ("Open all", "win.open-selected"),
                ("Edit", "win.edit-selected"),
            ]);
        } else {
            self.add_buttons(&[
                ("Open", "win.open-selected"),
                ("Open in split", "win.open-in-split"),
                ("Edit", "win.edit-selected"),
            ]);
        }
    }

    /// A group or a device.
    fn show_remote(&self, remote: &Remote, at: usize) {
        self.add_detail(&remote.name(at), "title");
        self.add_detail(&remote.path(at).join(" / "), "secondary");
        let source = self.library.sources.get(&remote.server.source).ok();
        let source_name = source.as_ref().map_or("the server", |source| source.name());
        let Some(device) = remote.device(at) else {
            let count = remote.devices(&[at]).len();
            self.add_detail(&words::count(count, "device"), "secondary");
            self.add_settings(&Chain::remote(remote, Some(at)));
            self.add_detail(&format!("Managed in {source_name}"), "secondary");
            self.add_buttons(&[
                ("Open all", "win.open-selected"),
                ("Settings", "win.edit-selected"),
                ("Copy…", "win.copy-to-local"),
            ]);
            return;
        };
        match remote.host(at) {
            Some(host) => {
                self.add_detail(&words::address(&host, remote.server.port), "monospace");
            }
            None => self.add_detail("It has no address that can be connected to.", ""),
        }
        self.add_settings(&Chain::remote(remote, Some(at)));
        let managed = gtk::Box::builder().spacing(4).build();
        let text = text_label(&format!("Managed in {source_name}"));
        text.add_css_class("secondary");
        managed.append(&text);
        if let Some(page) = source.and_then(|source| source.web_page(&remote.server, device)) {
            let link = gtk::LinkButton::with_label(&page, "Show it there");
            link.set_focus_on_click(false);
            link.add_css_class("inline");
            managed.append(&link);
        }
        self.details.append(&managed);
        self.add_buttons(&[
            ("Open", "win.open-selected"),
            ("Open in split", "win.open-in-split"),
            ("Settings", "win.edit-selected"),
            ("Copy…", "win.copy-to-local"),
        ]);
    }

    fn show_server(&self, remote: &Remote) {
        self.add_detail(&remote.server.name, "title");
        self.add_detail(&remote.server.address, "secondary");
        self.add_settings(&Chain::remote(remote, None));
        let sync = self.library.sync_state(remote.server.id);
        let state = match &remote.state {
            None => "Not synced yet.".to_owned(),
            Some(state) => {
                let age = words::duration(library::now().saturating_sub(state.read_at));
                format!("{}, synced {age} ago.", words::summary(&remote.summary))
            }
        };
        self.add_detail(&state, "secondary");
        if let Some(problem) = sync.problem {
            self.add_detail(&format!("The last sync failed. {problem}"), "error");
        }
        self.add_buttons(&[
            ("Edit server", "win.edit-selected"),
            ("Sync now", "win.sync-server"),
        ]);
    }

    fn handle(self: &Rc<Self>, request: Request) {
        match request {
            Request::Selected => self.show_selection(),
            Request::Open(id) => self.workspace.open_saved(vec![id], None),
            Request::Toggle(id) => self.toggle(id),
            Request::Move(ids, place) => self.move_items(&ids, place),
            Request::Copy(ids, place) => self.copy_items(&ids, Some(place)),
            Request::Action(name) => {
                // Does nothing if the action is not possible now.
                let _ = self.split.activate_action(&format!("win.{name}"), None);
            }
            Request::Menu(x, y) => self.show_menu(x, y),
        }
    }

    /// Gives the keyboard back to the tree, unless a session or a dialog got it
    /// through the chosen entry.
    fn connect_menu_closed(self: &Rc<Self>) {
        let weak = Rc::downgrade(self);
        self.menu.connect_closed(move |_| {
            let Some(panel) = weak.upgrade() else { return };
            let (weak, frames) = (weak.clone(), Cell::new(0));
            // GTK itself moves the keyboard at the end of the next frame, to
            // the divider. So this has to wait for the one after.
            panel.split.add_tick_callback(move |split, _| {
                if frames.replace(frames.get() + 1) < 2 {
                    return glib::ControlFlow::Continue;
                }
                if let Some(panel) = weak.upgrade() {
                    let focus = split.root().and_then(|root| root.focus());
                    let sessions = &panel.workspace.area;
                    if focus.is_none_or(|focus| !focus.is_ancestor(sessions))
                        && !panel.workspace.dialogs.is_busy()
                    {
                        panel.focus();
                    }
                }
                glib::ControlFlow::Break
            });
        });
    }

    fn show_menu(&self, x: f64, y: f64) {
        let (selected, local) = (self.view.selected(), self.selected_local());
        let tree = self.library.tree();
        let is_connection = |id: &RowId| match id {
            RowId::Local(id) => !tree.is_folder(*id),
            RowId::Device(_) => true,
            RowId::Section(_) | RowId::Group(_) => false,
        };
        let is_section = selected.iter().any(|id| matches!(id, RowId::Section(_)));
        let only_connections = selected.iter().all(is_connection);
        let open = match selected[..] {
            [RowId::Group(_)] => "Open all in group",
            _ if !only_connections => "Open all in folder",
            [] | [_] => "Open",
            _ => "Open all",
        };
        let model = gtk::gio::Menu::new();
        if !selected.is_empty() && !is_section {
            let mut entries = vec![(open, "win.open-selected")];
            if only_connections {
                entries.push(("Open in split", "win.open-in-split"));
            }
            model.append_section(None, &window::menu(&entries));
        }
        if selected.iter().any(|id| id.server().is_some()) {
            // Without what cannot be done there.
            let mut entries = Vec::new();
            if !is_section {
                entries.push(("Copy to local inventory…", "win.copy-to-local"));
            }
            match selected[..] {
                [RowId::Group(_) | RowId::Device(_)] => {
                    entries.push(("Settings…", "win.edit-selected"));
                    entries.push(("Settings hierarchy…", "win.settings-hierarchy"));
                }
                [RowId::Section(_)] => {
                    entries.push(("Edit server…", "win.edit-selected"));
                    entries.push(("Settings hierarchy…", "win.settings-hierarchy"));
                }
                _ => {}
            }
            entries.push(("Sync now", "win.sync-server"));
            model.append_section(None, &window::menu(&entries));
        } else {
            model.append_section(
                None,
                &window::menu(&[
                    ("New connection…", "win.new-connection"),
                    ("New folder…", "win.new-folder"),
                ]),
            );
        }
        if !local.is_empty() {
            let mut entries = vec![
                ("Edit…", "win.edit-selected"),
                ("Duplicate", "win.duplicate"),
                ("Delete", "win.delete"),
            ];
            if local.len() == 1 {
                entries.insert(1, ("Settings hierarchy…", "win.settings-hierarchy"));
            }
            if only_connections && local.len() == 1 {
                entries.push(("Save as template…", "win.save-as-template"));
            }
            model.append_section(None, &window::menu(&entries));
        }
        self.menu.set_menu_model(Some(&model));
        shortcuts::name_keys_in_menu(&self.menu);
        let point = gtk::graphene::Point::new(x as f32, y as f32);
        let point = self
            .menu
            .parent()
            .and_then(|side| self.view.root.compute_point(&side, &point))
            .unwrap_or(point);
        let place = gdk::Rectangle::new(point.x() as i32, point.y() as i32, 1, 1);
        self.menu.set_pointing_to(Some(&place));
        self.menu.popup();
    }

    // Folders

    fn toggle(self: &Rc<Self>, id: RowId) {
        // A search shows everything open, so there is nothing to toggle.
        if self.is_searching() {
            return;
        }
        {
            let mut looks = self.looks.borrow_mut();
            match id {
                RowId::Section(None) => looks.local_closed = !looks.local_closed,
                RowId::Section(Some(id)) => {
                    if !looks.closed_servers.remove(&id) {
                        looks.closed_servers.insert(id);
                    }
                }
                RowId::Local(id) => {
                    if !looks.open_folders.remove(&id) {
                        looks.open_folders.insert(id);
                    }
                }
                RowId::Group(path) => {
                    if !looks.open_groups.remove(&path) {
                        looks.open_groups.insert(path);
                    }
                }
                RowId::Device(_) => {}
            }
        }
        self.save_looks_soon();
        self.refresh();
    }

    pub fn open_all_folders(self: &Rc<Self>, open: bool) {
        let tree = self.library.tree();
        {
            let mut looks = self.looks.borrow_mut();
            looks.open_folders.clear();
            looks.open_groups.clear();
            if open {
                looks.closed_servers.clear();
                for remote in self.library.remotes() {
                    let items = remote.items().iter().enumerate();
                    let groups = items.filter(|(_, i)| matches!(i.content, Content::Group { .. }));
                    let groups = groups.map(|(at, _)| remote.group_path(at));
                    looks.open_groups.extend(groups);
                }
                looks.local_closed = false;
                let folders = tree.walk(None).into_iter().map(|(id, _)| id);
                looks
                    .open_folders
                    .extend(folders.filter(|id| tree.is_folder(*id)));
            }
        }
        self.save_looks_soon();
        self.refresh();
    }

    /// Selects items and opens the folders around them.
    fn reveal(self: &Rc<Self>, ids: &[Id]) {
        let tree = self.library.tree();
        {
            let mut looks = self.looks.borrow_mut();
            looks.local_closed = false;
            for id in ids {
                looks.open_folders.extend(tree.folders_above(*id));
            }
            // Those that were deleted.
            looks.open_folders.retain(|id| tree.is_folder(*id));
        }
        self.save_looks_soon();
        self.refresh();
        let rows: Vec<_> = ids.iter().copied().map(RowId::Local).collect();
        self.view.select(&rows);
    }

    // Commands

    fn show_result(&self, text: &str) {
        self.workspace.status.show(text);
    }

    /// "web-01" or "3 items"
    fn describe(&self, ids: &[Id]) -> String {
        let tree = self.library.tree();
        match ids {
            [id] => tree.get(*id).map_or("item".into(), |i| i.name.clone()),
            _ => words::count(ids.len(), "item"),
        }
    }

    pub fn open_selected(self: &Rc<Self>) {
        let (ids, without_address) = self.selected_connections();
        self.say_left_out(without_address);
        self.workspace.open_saved(ids, None);
    }

    pub fn open_in_split(self: &Rc<Self>) {
        let (ids, without_address) = self.selected_connections();
        self.say_left_out(without_address);
        self.workspace.open_in_split(ids);
    }

    fn say_left_out(&self, devices: usize) {
        if devices > 0 {
            let devices = words::count(devices, "device");
            self.show_result(&format!("Not opened: {devices} without a usable address."));
        }
    }

    // Inventory servers

    pub fn sync_now(self: &Rc<Self>) {
        inventories::sync_now(&self.workspace.safe, None);
    }

    pub fn sync_server(self: &Rc<Self>) {
        if let Some(remote) = self.selected_server() {
            inventories::sync_now(&self.workspace.safe, Some(remote.server.id));
        }
    }

    /// The settings of a group or device.
    fn edit_remote(self: &Rc<Self>, remote: &Arc<Remote>, at: usize) {
        let (content, device) = (remote.items()[at].content.clone(), remote.device_ref(at));
        let (weak, server, name) = (Rc::downgrade(self), remote.server.id, remote.name(at));
        let dialog = remote_dialog::new(&self.workspace.safe, remote, at, move |settings| {
            glib::spawn_future_local(async move {
                let Some(panel) = weak.upgrade() else { return };
                let change = |servers: &mut Vec<Server>| {
                    if let Some(server) = servers.iter_mut().find(|s| s.id == server) {
                        match (&content, &device) {
                            (Content::Group { level, id }, _) => {
                                server.set_group(level, id, &name, settings);
                            }
                            (Content::Device(_), Some(device)) => {
                                server.set_device(&device.kind, &device.id, &name, settings);
                            }
                            (Content::Device(_), None) => {}
                        }
                    }
                };
                let result = panel.library.change_servers(change).await;
                if let Err(error) = result {
                    let heading = "The settings were not saved";
                    let dialog = dialogs::problem(heading, &error.to_string());
                    panel.workspace.dialogs.show(dialog);
                }
            });
        });
        self.workspace.dialogs.show(dialog);
    }

    pub fn copy_to_local(self: &Rc<Self>) {
        self.copy_items(&self.view.selected(), None);
    }

    /// Without a place, it is asked for. With one, only if there is something
    /// to decide.
    fn copy_items(self: &Rc<Self>, ids: &[RowId], place: Option<Place>) {
        let tree = self.library.tree();
        let plan = CopyPlan::new(&self.library.remotes(), ids, &tree);
        if plan.devices == 0 {
            let text = "Nothing was copied, because there is no device with a usable address.";
            self.show_result(text);
            return;
        }
        if let Some(place) = place
            && !copy_dialog::is_needed(&plan)
        {
            self.copy_now(&plan, place, false);
            return;
        }
        let start = place.unwrap_or(Place {
            parent: None,
            before: None,
        });
        let (weak, plan) = (Rc::downgrade(self), Rc::new(plan));
        let chosen = plan.clone();
        let done = move |place, with_folders| {
            if let Some(panel) = weak.upgrade() {
                panel.copy_now(&chosen, place, with_folders);
            }
        };
        let dialog = copy_dialog::new(&tree, &plan, start, place.is_some(), done);
        self.workspace.dialogs.show(dialog);
    }

    fn copy_now(self: &Rc<Self>, plan: &CopyPlan, place: Place, with_folders: bool) {
        let what = format!("copying {}", words::count(plan.devices, "device"));
        let result = self
            .library
            .change(what, |tree| plan.apply(tree, place, with_folders));
        match result {
            Ok(copied) => {
                self.reveal(&copied.items);
                let count = words::count(copied.connections, "device");
                self.show_result(&format!(
                    "Copied {count}. {} takes it back.",
                    shortcuts::undo_in_tree()
                ));
            }
            Err(error) => self.show_result(&error.to_string()),
        }
    }

    pub fn new_connection(self: &Rc<Self>) {
        self.create(Kind::Connection {
            host: String::new(),
            port: ropewalk_core::address::DEFAULT_PORT,
            notes: String::new(),
            origin: None,
        });
    }

    pub fn new_folder(self: &Rc<Self>) {
        self.create(Kind::Folder);
    }

    /// In the selected folder, or next to the selected connection.
    /// The selected folder, or the one that the selected connection is in.
    fn selected_folder(&self) -> Option<Id> {
        let tree = self.library.tree();
        let id = self.view.selected().first()?.local()?;
        let item = tree.get(id)?;
        if item.is_folder() {
            Some(id)
        } else {
            item.parent
        }
    }

    /// Offers to save the address of a session that belongs to no connection.
    fn save_pane(self: &Rc<Self>, pane: &Rc<Pane>) {
        let Source::Address {
            target,
            login,
            key_file,
        } = pane.source()
        else {
            return;
        };
        if let Some(problem) = self.library.problem() {
            self.show_result(&problem);
            return;
        }
        let remark = key_file.map(|path| {
            format!(
                "This session uses the key file {}. To keep using it, choose “Saved credential” \
                 and create one with this file.",
                path.display()
            )
        });
        let item = Item {
            name: target.host.clone(),
            parent: self.selected_folder(),
            settings: Settings {
                // "Ask" without a user name is what applies anyway.
                login: Some(login.with_user(pane.user()))
                    .filter(|login| *login != Login::default()),
                ..Settings::default()
            },
            kind: Kind::Connection {
                host: target.host,
                port: target.port,
                notes: String::new(),
                origin: None,
            },
        };
        let (weak, pane) = (Rc::downgrade(self), Rc::downgrade(pane));
        let dialog = edit_dialog::new(
            &self.library.tree(),
            &self.workspace.safe,
            None,
            item,
            remark.as_deref(),
            move |item| {
                let Some(panel) = weak.upgrade() else { return };
                let what = format!("creating {}", item.name);
                match panel.library.change(what, |tree| tree.add(item)) {
                    Ok(id) => {
                        panel.reveal(&[id]);
                        if let Some(pane) = pane.upgrade() {
                            pane.set_saved(id);
                        }
                    }
                    Err(error) => panel.show_result(&error.to_string()),
                }
            },
        );
        self.workspace.dialogs.show(dialog);
    }

    fn create(self: &Rc<Self>, kind: Kind) {
        let tree = self.library.tree();
        let parent = self.selected_folder();
        let item = Item {
            name: String::new(),
            parent,
            settings: Settings::default(),
            kind,
        };
        let weak = Rc::downgrade(self);
        let dialog = edit_dialog::new(&tree, &self.workspace.safe, None, item, None, move |item| {
            let Some(panel) = weak.upgrade() else { return };
            let what = format!("creating {}", item.name);
            match panel.library.change(what, |tree| tree.add(item)) {
                Ok(id) => panel.reveal(&[id]),
                Err(error) => panel.show_result(&error.to_string()),
            }
        });
        self.workspace.dialogs.show(dialog);
    }

    /// Where the settings of the selected entry come from. `None` if not exactly
    /// one is selected.
    fn selected_chain(&self) -> Option<Chain> {
        let selected = self.view.selected();
        let [id] = &selected[..] else { return None };
        if let Some(id) = id.local() {
            return Chain::local(&self.library.tree(), id);
        }
        let remote = self.library.remote(id.server()?)?;
        Some(Chain::remote(&remote, id.find_in(&remote)))
    }

    /// Says which sessions the selected entry has, or those inside it.
    fn open_sessions(&self) -> Option<String> {
        let counts = self.workspace.open_counts();
        let selected = self.view.selected();
        let open = match &selected[..] {
            [RowId::Section(Some(server))] => {
                let is_there = |id: &&ConnectionId| matches!(id, ConnectionId::Device(d) if d.server == *server);
                counts.keys().filter(is_there).count()
            }
            _ => {
                let (connections, _) = self.selected_connections();
                connections
                    .iter()
                    .filter(|id| counts.contains_key(id))
                    .count()
            }
        };
        let is_connection = match selected.first() {
            Some(RowId::Local(id)) => !self.library.tree().is_folder(*id),
            Some(RowId::Device(_)) => true,
            _ => false,
        };
        match open {
            0 => None,
            _ if is_connection => Some("This connection has an open session.".into()),
            1 => Some("1 connection in here has an open session.".into()),
            count => Some(format!("{count} connections in here have open sessions.")),
        }
    }

    pub fn show_settings_hierarchy(self: &Rc<Self>) {
        let Some(chain) = self.selected_chain() else {
            return;
        };
        let (edit, go) = (Rc::downgrade(self), Rc::downgrade(self));
        let dialog = settings_hierarchy::new(
            &self.workspace.safe,
            chain,
            self.open_sessions().as_deref(),
            move || {
                if let Some(panel) = edit.upgrade() {
                    panel.edit_selected();
                }
            },
            move |id| {
                let Some(panel) = go.upgrade() else { return };
                match id.local() {
                    Some(id) => panel.reveal(&[id]),
                    // Everything around a visible row is visible as well.
                    None => panel.view.select(std::slice::from_ref(id)),
                }
            },
        );
        self.workspace.dialogs.show(dialog);
    }

    pub fn edit_selected(self: &Rc<Self>) {
        if let [id] = &self.view.selected()[..]
            && let Some(remote) = id.server().and_then(|id| self.library.remote(id))
        {
            match id.find_in(&remote) {
                Some(at) => self.edit_remote(&remote, at),
                None => inventories::edit_server(&self.workspace.safe, remote.server.id),
            }
            return;
        }
        let tree = self.library.tree();
        let ids = self.selected_local();
        let [id] = ids[..] else {
            self.edit_several(ids);
            return;
        };
        let Some(item) = tree.get(id).cloned() else {
            return;
        };
        let weak = Rc::downgrade(self);
        let dialog = edit_dialog::new(
            &tree,
            &self.workspace.safe,
            Some(id),
            item,
            None,
            move |item| {
                let Some(panel) = weak.upgrade() else { return };
                let what = format!("editing {}", item.name);
                match panel.library.change(what, |tree| tree.edit(id, item)) {
                    Ok(()) => panel.reveal(&[id]),
                    Err(error) => panel.show_result(&error.to_string()),
                }
            },
        );
        self.workspace.dialogs.show(dialog);
    }

    fn edit_several(self: &Rc<Self>, ids: Vec<Id>) {
        if ids.is_empty() {
            return;
        }
        let weak = Rc::downgrade(self);
        let items = ids.clone();
        let done = move |edit: BulkEdit| {
            let Some(panel) = weak.upgrade() else { return };
            let what = format!("editing {}", panel.describe(&ids));
            match panel.library.change(what, |tree| edit.apply(tree, &ids)) {
                Ok(outcome) => {
                    if outcome.folder > 0 {
                        panel.reveal(&ids);
                    }
                    let count = words::count(outcome.items, "item");
                    panel.show_result(&format!(
                        "Changed {count}. {} takes it back.",
                        shortcuts::undo_in_tree()
                    ));
                }
                Err(error) => panel.show_result(&error.to_string()),
            }
        };
        let tree = self.library.tree();
        let dialog = bulk_dialog::new(&tree, &self.workspace.safe, items, done);
        self.workspace.dialogs.show(dialog);
    }

    pub fn save_as_template(self: &Rc<Self>) {
        let tree = self.library.tree();
        if let [id] = self.selected_local()[..]
            && let Some(item) = tree.get(id)
            && let Some(template) = Template::from_connection(item)
        {
            let has_own = matches!(item.settings.login, Some(Login::Own { .. }));
            let remark = has_own.then_some(
                "The login belongs to this connection only, so it is not part of the template.",
            );
            templates::save_as(&self.workspace.safe, template, remark);
        }
    }

    pub fn duplicate(self: &Rc<Self>) {
        let ids = self.selected_local();
        let what = format!("duplicating {}", self.describe(&ids));
        let result = self
            .library
            .change(what, |tree| Ok::<_, TreeError>(tree.duplicate(&ids)));
        if let Ok(copies) = result {
            self.reveal(&copies);
        }
    }

    /// Asks only if a folder with something inside or a jump host in use is
    /// among them: everything else is in plain sight and can be undone.
    pub fn delete(self: &Rc<Self>) {
        let tree = self.library.tree();
        let ids = tree.outermost(&self.selected_local());
        let uses = tree.uses_as_jump(&ids);
        let connections = tree.connections(&ids);
        let templates = self
            .library
            .templates_where(|template| template.uses_as_jump(&connections));
        let servers = self
            .library
            .servers_where(|settings| settings.uses_as_jump(&connections));
        let nothing_inside = ids.iter().all(|id| tree.children(Some(*id)).is_empty());
        let is_unused = uses.is_empty() && templates.is_empty() && servers.is_empty();
        if nothing_inside && is_unused {
            self.delete_now(&ids);
            return;
        }
        let connections = connections.len();
        let inside: usize = ids.iter().map(|id| tree.walk(Some(*id)).len()).sum();
        let heading = match ids[..] {
            [id] if tree.is_folder(id) => format!("Delete the folder “{}”?", self.describe(&ids)),
            [_] => format!("Delete “{}”?", self.describe(&ids)),
            _ => format!("Delete {} items?", ids.len()),
        };
        let mut body = String::new();
        if !nothing_inside {
            let folders = ids.len() + inside - connections;
            body += &format!(
                "This deletes {} and {}. ",
                words::count(folders, "folder"),
                words::count(connections, "connection"),
            );
        }
        if !uses.is_empty() {
            body += "Used as jump host by:\n";
            body += &words::uses(&tree, &uses, &[], &[]);
            body += "\nThese will connect directly, and so will everything that inherits from \
                     them.\n";
        }
        if !templates.is_empty() {
            body += "Used as jump host in:\n";
            body += &words::uses(&tree, &[], &templates, &[]);
            body += "\nNew connections from there will need another jump host.\n";
        }
        if !servers.is_empty() {
            body += "Used as jump host for:\n";
            body += &words::uses(&tree, &[], &[], &servers);
            body += "\nDevices there cannot be opened until you undo this or choose another jump \
                     host.\n";
        }
        body += "Open sessions are not closed. You can undo this until Ropewalk closes.";
        let weak = Rc::downgrade(self);
        self.workspace
            .dialogs
            .show(dialogs::delete(&heading, &body, move || {
                if let Some(panel) = weak.upgrade() {
                    panel.delete_now(&ids);
                }
            }));
    }

    fn delete_now(self: &Rc<Self>, ids: &[Id]) {
        let name = self.describe(ids);
        let result = self.library.change(format!("deleting {name}"), |tree| {
            tree.remove(ids);
            Ok::<_, TreeError>(())
        });
        if result.is_ok() {
            self.show_result(&format!(
                "Deleted {name}. {} brings it back.",
                shortcuts::undo_in_tree()
            ));
        }
    }

    fn move_items(self: &Rc<Self>, ids: &[Id], place: Place) {
        let name = self.describe(ids);
        let before = self.library.tree();
        let result = self
            .library
            .change(format!("moving {name}"), |tree| tree.move_items(ids, place));
        match result {
            Ok(()) if self.library.tree() == before => {}
            Ok(()) => {
                self.reveal(ids);
                self.show_result(&format!("Moved {name}."));
            }
            Err(error) => self.show_result(&error.to_string()),
        }
    }

    pub fn undo(self: &Rc<Self>) {
        if let Some(what) = self.library.undo() {
            self.show_result(&format!("Took back: {what}."));
        }
    }

    pub fn redo(self: &Rc<Self>) {
        if let Some(what) = self.library.redo() {
            self.show_result(&format!("Done again: {what}."));
        }
    }
}

fn vertical(spacing: i32, class: &str) -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(spacing)
        .css_classes([class])
        .build()
}

fn text_label(text: &str) -> gtk::Label {
    gtk::Label::builder()
        .label(text)
        .xalign(0.0)
        .wrap(true)
        .wrap_mode(gtk::pango::WrapMode::WordChar)
        .build()
}

/// What a button below the tree does, if its label does not say it all.
fn help_for(action: &str) -> &'static str {
    match action {
        "open-selected" => "Open in a new tab",
        "edit-selected" => "Change the settings",
        "copy-to-local" => "Copy to the local inventory, where it can be changed",
        _ => "",
    }
}

/// A button that shows only an icon. Its name is the tooltip, together with
/// the key, and is read out.
fn icon_button(icon: &gtk::DrawingArea, name: &str, action: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .child(icon)
        .tooltip_text(shortcuts::with_keys(name, action))
        .action_name(format!("win.{action}"))
        .focus_on_click(false)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}
