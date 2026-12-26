//! The left side: search, tree, and what applies to the selected item.

use std::cell::{Cell, RefCell};
use std::collections::HashSet;
use std::rc::Rc;
use std::time::Duration;

use gtk::prelude::*;
use gtk::{gdk, glib};
use ropewalk_core::bulk::BulkEdit;
use ropewalk_core::rows::{self, Row};
use ropewalk_core::settings::{Label, Login, Settings};
use ropewalk_core::storage::WindowState;
use ropewalk_core::template::Template;
use ropewalk_core::tree::{Id, Item, Kind, Place, TreeError};

use crate::library::{Library, Notice};
use crate::pane::{Pane, Source};
use crate::side_split::SideSplit;
use crate::tree_view::{Entry, Request, TreeView};
use crate::workspace::Workspace;
use crate::{bulk_dialog, dialogs, edit_dialog, icons, templates, window, words};

/// Dragging the edge changes the width many times. Only the result is saved.
const SAVE_LOOKS_AFTER: Duration = Duration::from_millis(500);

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
        let new_folder = gtk::Button::builder()
            .child(&icons::new_folder())
            .tooltip_text("New folder")
            .action_name("win.new-folder")
            .focus_on_click(false)
            .build();
        new_folder.update_property(&[gtk::accessible::Property::Label("New folder")]);
        let top = gtk::Box::builder()
            .spacing(6)
            .css_classes(["search-row"])
            .build();
        top.append(&search);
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
        ] {
            if let Some(problem) = problem {
                let dialog = dialogs::problem(heading, &problem);
                self.workspace.dialogs.show(dialog);
            }
        }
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
        let open: HashSet<Id> = self.looks.borrow().open_folders.iter().copied().collect();
        rows::rows(&self.library.tree(), &open, &self.search.text())
    }

    fn select_first_match(&self) {
        let rows = self.rows();
        let connection = rows.iter().find(|row| row.folder.is_none());
        if let Some(row) = connection.or(rows.first()) {
            self.view.select(&[row.id]);
        }
    }

    pub fn refresh(&self) {
        let tree = self.library.tree();
        let problem = self.library.problem();
        self.problem.set_visible(problem.is_some());
        self.problem_text
            .set_label(problem.as_deref().unwrap_or_default());

        let searching = !self.search.text().trim().is_empty();
        let open = searching || !self.looks.borrow().local_closed;
        let rows = self.rows();
        self.hint.set_visible(rows.is_empty() && problem.is_none());
        self.hint.set_label(if searching {
            "Nothing found."
        } else {
            "No connections yet. Add the first one with “New connection”."
        });
        let sessions = self.workspace.open_counts();
        let items = rows.into_iter().filter(|_| open).map(|row| Entry::Item {
            sessions: sessions.get(&row.id).copied().unwrap_or_default(),
            row,
        });
        let entries: Vec<_> = std::iter::once(Entry::Section { open })
            .chain(items)
            .collect();
        self.view.update(tree, problem.is_none(), &entries);
        self.show_selection();
    }

    /// Details and possible actions for what is selected.
    fn show_selection(&self) {
        let selected = self.view.selected();
        let tree = self.library.tree();
        let connections = tree.connections(&selected).len();
        let mut possible = vec!["expand-all", "collapse-all", "reload"];
        if self.library.problem().is_none() {
            possible.extend(["new-connection", "new-folder"]);
            if !selected.is_empty() {
                possible.extend(["duplicate", "delete", "edit-selected"]);
            }
        }
        if let [id] = selected[..]
            && !tree.is_folder(id)
        {
            possible.push("save-as-template");
        }
        if connections > 0 {
            possible.extend(["open-selected", "open-in-split"]);
        }
        if self.library.can_undo() {
            possible.push("undo");
        }
        (self.possible)(&possible);

        while let Some(child) = self.details.first_child() {
            self.details.remove(&child);
        }
        let add = |text: &str, class: &str| {
            let label = text_label(text);
            if !class.is_empty() {
                label.add_css_class(class);
            }
            self.details.append(&label);
        };
        let one = match selected[..] {
            [id] => tree.get(id).map(|item| (id, item)),
            _ => None,
        };
        match one {
            None if selected.is_empty() => {
                add("Select a connection to see its details.", "secondary");
                return;
            }
            None => {
                add(&format!("{} items selected", selected.len()), "title");
                add(&words::count(connections, "connection"), "secondary");
            }
            Some((id, item)) => {
                add(&item.name, "title");
                let path = tree.path(id);
                if !path.is_empty() {
                    add(&path.join(" / "), "secondary");
                }
                match &item.kind {
                    Kind::Folder => add(&words::count(connections, "connection"), "secondary"),
                    Kind::Connection { host, port, .. } => {
                        let address = if host.contains(':') {
                            format!("[{host}]:{port}")
                        } else {
                            format!("{host}:{port}")
                        };
                        add(&address, "monospace");
                    }
                }
                let login = tree.effective(id, |s| &s.login);
                let origin = words::origin(&tree, &login);
                add(
                    &format!(
                        "Login: {}{origin}",
                        words::login(&login.value, &self.workspace.safe.vault)
                    ),
                    "",
                );
                let jump = tree.effective(id, |s| &s.jump);
                if jump.value.host().is_some_and(|host| host != id) {
                    let origin = words::origin(&tree, &jump);
                    let word = words::jump(&tree, jump.value);
                    add(&format!("Jump host: {word}{origin}"), "");
                }
                let logging = tree.effective(id, |s| &s.logging);
                let origin = words::origin(&tree, &logging);
                let word = words::logging(logging.value);
                add(&format!("Logging: {word}{origin}"), "");
                let label = tree.effective(id, |s| &s.label);
                if label.value != Label::None {
                    let origin = words::origin(&tree, &label);
                    add(
                        &format!("Label: {}{origin}", words::label(&label.value)),
                        "",
                    );
                }
            }
        }
        let is_connection = one.is_some_and(|(_, item)| !item.is_folder());
        let open = if is_connection { "Open" } else { "Open all" };
        let mut buttons = vec![(open, "win.open-selected")];
        if is_connection {
            buttons.push(("Open in split", "win.open-in-split"));
        }
        buttons.push(("Edit", "win.edit-selected"));
        let row = gtk::Box::builder().spacing(6).margin_top(4).build();
        for (number, (label, action)) in buttons.into_iter().enumerate() {
            let button = gtk::Button::builder()
                .label(label)
                .action_name(action)
                .focus_on_click(false)
                .build();
            if number == 0 {
                button.add_css_class("suggested-action");
            }
            row.append(&button);
        }
        self.details.append(&row);
    }

    fn handle(self: &Rc<Self>, request: Request) {
        match request {
            Request::Selected => self.show_selection(),
            Request::Open(id) => self.workspace.open_saved(vec![id], None),
            Request::Toggle(id) => self.toggle(id),
            Request::Move(ids, place) => self.move_items(&ids, place),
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
        let selected = self.view.selected();
        let tree = self.library.tree();
        let only_connections = selected.iter().all(|id| !tree.is_folder(*id));
        let open = match selected.len() {
            _ if !only_connections => "Open all in folder",
            0 | 1 => "Open",
            _ => "Open all",
        };
        let model = gtk::gio::Menu::new();
        if !selected.is_empty() {
            let mut entries = vec![(open, "win.open-selected", "")];
            if only_connections {
                entries.push(("Open in split", "win.open-in-split", ""));
            }
            model.append_section(None, &window::menu(&entries));
        }
        model.append_section(
            None,
            &window::menu(&[
                ("New connection…", "win.new-connection", ""),
                ("New folder…", "win.new-folder", ""),
            ]),
        );
        if !selected.is_empty() {
            let mut entries = vec![
                ("Edit…", "win.edit-selected", "F2"),
                ("Duplicate", "win.duplicate", ""),
                ("Delete", "win.delete", "Delete"),
            ];
            if only_connections && selected.len() == 1 {
                entries.push(("Save as template…", "win.save-as-template", ""));
            }
            model.append_section(None, &window::menu(&entries));
        }
        self.menu.set_menu_model(Some(&model));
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

    fn toggle(self: &Rc<Self>, id: Option<Id>) {
        // A search shows everything open, so there is nothing to toggle.
        if !self.search.text().trim().is_empty() {
            return;
        }
        {
            let mut looks = self.looks.borrow_mut();
            match id {
                None => looks.local_closed = !looks.local_closed,
                Some(id) => {
                    if !looks.open_folders.remove(&id) {
                        looks.open_folders.insert(id);
                    }
                }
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
            if open {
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
        self.view.select(ids);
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
        let ids = self.library.tree().connections(&self.view.selected());
        self.workspace.open_saved(ids, None);
    }

    pub fn open_in_split(self: &Rc<Self>) {
        let ids = self.library.tree().connections(&self.view.selected());
        self.workspace.open_in_split(ids);
    }

    pub fn new_connection(self: &Rc<Self>) {
        self.create(Kind::Connection {
            host: String::new(),
            port: ropewalk_core::address::DEFAULT_PORT,
            notes: String::new(),
        });
    }

    pub fn new_folder(self: &Rc<Self>) {
        self.create(Kind::Folder);
    }

    /// In the selected folder, or next to the selected connection.
    /// The selected folder, or the one that the selected connection is in.
    fn selected_folder(&self) -> Option<Id> {
        let tree = self.library.tree();
        let id = *self.view.selected().first()?;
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
                login: Some(login).filter(|login| *login != Login::default()),
                ..Settings::default()
            },
            kind: Kind::Connection {
                host: target.host,
                port: target.port,
                notes: String::new(),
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

    pub fn edit_selected(self: &Rc<Self>) {
        let tree = self.library.tree();
        let ids = self.view.selected();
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
                        "Changed {count}. Ctrl+Z in the tree takes it back."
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
        if let [id] = self.view.selected()[..]
            && let Some(template) = tree.get(id).and_then(Template::from_connection)
        {
            templates::save_as(&self.workspace.safe, template);
        }
    }

    pub fn duplicate(self: &Rc<Self>) {
        let ids = self.view.selected();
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
        let ids = tree.outermost(&self.view.selected());
        let uses = tree.uses_as_jump(&ids);
        let connections = tree.connections(&ids);
        let templates = self
            .library
            .templates_where(|template| template.uses_as_jump(&connections));
        let nothing_inside = ids.iter().all(|id| tree.children(Some(*id)).is_empty());
        if nothing_inside && uses.is_empty() && templates.is_empty() {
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
            body += &words::uses(&tree, &uses, &[]);
            body += "\nThese will connect directly, and so will everything that inherits from \
                     them.\n";
        }
        if !templates.is_empty() {
            body += "Used as jump host in:\n";
            body += &words::uses(&tree, &[], &templates);
            body += "\nNew connections from there will need another jump host.\n";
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
                "Deleted {name}. Ctrl+Z in the tree brings it back."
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
