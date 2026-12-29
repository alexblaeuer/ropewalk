//! The dialogs for export, import and undoing an import.

use std::cell::{Cell, RefCell};
use std::collections::HashMap;
use std::path::PathBuf;
use std::rc::Rc;

use adw::prelude::*;
use gtk::{gio, glib};
use ropewalk_core::settings::Field;
use ropewalk_core::transfer::{
    Change, Choice, CommandsAt, CommandsPlace, Contents, Current, Decisions, ENCRYPTED, Entry,
    EntryKey, MIN_PASSPHRASE, PLAIN, Package, Plan, State, TransferError, part_of_tree,
};
use ropewalk_core::tree::{Id, Tree};
use ropewalk_core::vault::{Secrets, Status, VaultError};
use secrecy::{ExposeSecret, SecretString};

use crate::dialogs::{self, CANCEL, CONTINUE, Form};
use crate::edit_dialog::{drop_down, error_label, folders, grid_row, note};
use crate::safe::Safe;
use crate::words;

const REPLACE: &str = "replace";
/// So many entries are listed. More would make the dialog slow.
const SHOWN: usize = 200;
const WIDTH: i32 = 520;

fn start(safe: &Rc<Safe>, run: impl AsyncFnOnce(Rc<Safe>) + 'static) {
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        if let Some(problem) = safe.library.any_problem() {
            let heading = "Import and export are not possible";
            safe.dialogs.show(dialogs::problem(heading, &problem));
            return;
        }
        run(safe).await;
    });
}

pub fn export(safe: &Rc<Safe>) {
    start(safe, async |safe| run_export(&safe).await);
}

pub fn import(safe: &Rc<Safe>) {
    start(safe, async |safe| run_import(&safe).await);
}

pub fn undo(safe: &Rc<Safe>) {
    let safe = safe.clone();
    glib::spawn_future_local(async move { run_undo(&safe).await });
}

fn scrolled(child: &impl IsA<gtk::Widget>, height: i32) -> gtk::ScrolledWindow {
    gtk::ScrolledWindow::builder()
        .child(child)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .min_content_height(height)
        .max_content_height(height)
        .has_frame(true)
        .build()
}

fn content() -> gtk::Box {
    gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .width_request(WIDTH)
        .build()
}

fn file_filters() -> gio::ListStore {
    let filter = gtk::FileFilter::new();
    filter.set_name(Some("Ropewalk exports"));
    filter.add_pattern(&format!("*.{ENCRYPTED}"));
    filter.add_pattern(&format!("*.{PLAIN}"));
    let all = gtk::FileFilter::new();
    all.set_name(Some("All files"));
    all.add_pattern("*");
    let filters = gio::ListStore::new::<gtk::FileFilter>();
    filters.append(&filter);
    filters.append(&all);
    filters
}

// Export

const ALL: u32 = 0;
const SOME: u32 = 1;

struct ExportFields {
    dialog: adw::AlertDialog,
    current: Package,
    connections: gtk::DropDown,
    folders: Vec<(Id, gtk::CheckButton)>,
    folder_list: gtk::ScrolledWindow,
    templates: gtk::CheckButton,
    sets: gtk::CheckButton,
    servers: gtk::CheckButton,
    settings: gtk::CheckButton,
    secrets: gtk::CheckButton,
    encrypted: gtk::CheckButton,
    /// Whether to encrypt without secrets.
    wants_encryption: Cell<bool>,
    remark: gtk::Label,
}

impl ExportFields {
    fn new(safe: &Rc<Safe>, current: Package) -> Rc<Self> {
        let dialog = adw::AlertDialog::new(Some("Export"), Some("Choose what the file contains."));
        dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Continue…")]);
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(CONTINUE));
        dialog.set_close_response(CANCEL);

        let empty = Tree::default();
        let tree = current.tree.as_ref().unwrap_or(&empty);
        let list = gtk::Box::new(gtk::Orientation::Vertical, 2);
        let mut checks = Vec::new();
        let (ids, names) = folders(tree, &[]);
        for (id, name) in ids.into_iter().zip(names) {
            // The first one is the top level.
            let Some(id) = id else { continue };
            let check = gtk::CheckButton::with_label(&name);
            list.append(&check);
            checks.push((id, check));
        }
        let check = |text: &str, count: Option<usize>| {
            let label = match count {
                Some(count) => format!("{text} ({count})"),
                None => text.to_owned(),
            };
            let check = gtk::CheckButton::with_label(&label);
            check.set_active(count != Some(0));
            check.set_sensitive(count != Some(0));
            check
        };
        fn count<T>(list: &Option<Vec<T>>) -> Option<usize> {
            Some(list.as_ref().map_or(0, Vec::len))
        }
        let connections = drop_down(&[
            "All local connections and folders",
            "Selected folders",
            "None",
        ]);
        let fields = Rc::new(Self {
            connections,
            folder_list: scrolled(&list, 140),
            folders: checks,
            templates: check("Templates", count(&current.templates)),
            sets: check("Highlight sets", count(&current.sets)),
            servers: check("Inventory servers", count(&current.servers)),
            settings: check("Settings", None),
            secrets: gtk::CheckButton::with_label("Credentials and API tokens"),
            encrypted: gtk::CheckButton::with_label("Encrypt the file with a passphrase"),
            wants_encryption: Cell::new(true),
            remark: note(""),
            dialog,
            current,
        });
        fields.secrets.set_active(false);
        let has_vault = safe.vault.status() != Status::Missing;
        fields.secrets.set_sensitive(has_vault);
        if !has_vault {
            let help = "There is no vault yet, so there are none";
            fields.secrets.set_tooltip_text(Some(help));
        }
        fields.encrypted.set_active(true);
        fields.arrange();
        fields.refresh();
        fields
    }

    fn arrange(self: &Rc<Self>) {
        let grid = gtk::Grid::builder()
            .column_spacing(12)
            .row_spacing(8)
            .build();
        let rows: [(&str, &gtk::Widget); 8] = [
            ("Connections", self.connections.upcast_ref()),
            ("", self.folder_list.upcast_ref()),
            ("Also", self.templates.upcast_ref()),
            ("", self.sets.upcast_ref()),
            ("", self.servers.upcast_ref()),
            ("", self.settings.upcast_ref()),
            ("Secrets", self.secrets.upcast_ref()),
            ("Protection", self.encrypted.upcast_ref()),
        ];
        for (row, (text, widget)) in (0..).zip(rows) {
            widget.set_hexpand(true);
            grid_row(&grid, row, text, widget);
        }
        self.folder_list
            .update_property(&[gtk::accessible::Property::Label("Folders to export")]);
        let all = content();
        all.append(&grid);
        all.append(&self.remark);
        self.dialog.set_extra_child(Some(&all));
        self.dialog.set_focus(Some(&self.connections));

        let weak = Rc::downgrade(self);
        let refresh = move || {
            if let Some(fields) = weak.upgrade() {
                fields.refresh();
            }
        };
        let run = refresh.clone();
        self.connections.connect_selected_notify(move |_| run());
        let others = [&self.templates, &self.sets, &self.servers, &self.settings];
        let folders = self.folders.iter().map(|(_, check)| check);
        for check in others.into_iter().chain([&self.secrets]).chain(folders) {
            let run = refresh.clone();
            check.connect_toggled(move |_| run());
        }
        let weak = Rc::downgrade(self);
        self.encrypted.connect_toggled(move |check| {
            if let Some(fields) = weak.upgrade() {
                // Not while it is switched on for the secrets.
                if !fields.secrets.is_active() {
                    fields.wants_encryption.set(check.is_active());
                }
                fields.refresh();
            }
        });
    }

    fn package(&self) -> Package {
        let current = &self.current;
        let tree = match self.connections.selected() {
            ALL => current.tree.clone(),
            SOME => {
                let chosen = self.folders.iter().filter(|(_, check)| check.is_active());
                let ids: Vec<_> = chosen.map(|(id, _)| *id).collect();
                let tree = current.tree.as_ref().filter(|_| !ids.is_empty());
                tree.map(|tree| part_of_tree(tree, &ids))
            }
            _ => None,
        };
        fn of<T: Clone>(check: &gtk::CheckButton, part: &Option<T>) -> Option<T> {
            part.clone().filter(|_| check.is_active())
        }
        Package {
            tree,
            templates: of(&self.templates, &current.templates),
            sets: of(&self.sets, &current.sets),
            servers: of(&self.servers, &current.servers),
            settings: of(&self.settings, &current.settings),
        }
    }

    fn refresh(&self) {
        let is_some = self.connections.selected() == SOME;
        self.folder_list.set_visible(is_some);
        let with_secrets = self.secrets.is_active();
        self.encrypted.set_sensitive(!with_secrets);
        let encrypt = with_secrets || self.wants_encryption.get();
        if self.encrypted.is_active() != encrypt {
            self.encrypted.set_active(encrypt);
        }
        let package = self.package();
        let is_incomplete = is_some && package.tree.is_none();
        let is_possible = !is_incomplete && (with_secrets || !package.is_empty());
        self.dialog.set_response_enabled(CONTINUE, is_possible);
        let missing = match is_incomplete {
            true => "Select a folder first",
            false => "Choose something to export first",
        };
        dialogs::explain_button(&self.dialog, (!is_possible).then_some(missing));

        let mut remarks = Vec::new();
        if with_secrets {
            let which = match self.connections.selected() {
                SOME => "Only the credentials that the exported entries use are included.",
                _ => "All credentials are included.",
            };
            remarks.push(format!(
                "{which} A file with credentials or tokens is always encrypted. Private key files \
                 are never included."
            ));
        }
        if !encrypt {
            remarks.push(
                "Everybody who gets this file can read server names, addresses, user names, notes \
                 and commands after login."
                    .into(),
            );
        }
        if is_some {
            remarks.push(
                "The folders around the selected ones come along, because settings are inherited \
                 from them."
                    .into(),
            );
        }
        let missing = package.missing_jumps();
        if let (false, Some(tree)) = (missing.is_empty(), &self.current.tree) {
            let names = missing.iter().filter(|id| tree.get(**id).is_some());
            let names: Vec<_> = names.map(|id| words::full_path(tree, *id)).collect();
            if !names.is_empty() {
                let names = words::list(&shorten(names));
                remarks.push(format!(
                    "Used as jump host, but not in the file: {names}. Without them, the \
                     connections behind them cannot be opened on another computer."
                ));
            }
        }
        self.remark.set_label(&remarks.join("\n\n"));
        self.remark.set_visible(!remarks.is_empty());
    }
}

/// The first few, and how many more there are.
fn shorten(mut names: Vec<String>) -> Vec<String> {
    const NAMED: usize = 8;
    if names.len() > NAMED {
        let more = names.len() - NAMED;
        names.truncate(NAMED);
        names.push(format!("{more} more"));
    }
    names
}

fn say_failed(safe: &Safe, heading: &str, error: &TransferError) {
    let dialog = dialogs::problem(heading, &error.to_string());
    safe.dialogs.show(dialog);
}

const NOT_EXPORTED: &str = "Nothing was exported";
const NOT_IMPORTED: &str = "Nothing was imported";

async fn run_export(safe: &Rc<Safe>) {
    let current = match safe.library.current().await {
        Ok(current) => current.package,
        Err(error) => return say_failed(safe, NOT_EXPORTED, &error.into()),
    };
    let fields = ExportFields::new(safe, current);
    if safe.ask(fields.dialog.clone(), false).await != CONTINUE {
        return;
    }
    let package = fields.package();
    let secrets = if fields.secrets.is_active() {
        let only_used = fields.connections.selected() == SOME;
        match take_secrets(safe, &package, only_used).await {
            Some(secrets) => Some(secrets),
            None => return,
        }
    } else {
        None
    };
    let encrypt = secrets.is_some() || fields.encrypted.is_active();
    let passphrase = if encrypt {
        match new_passphrase(safe).await {
            Some(passphrase) => Some(passphrase),
            None => return,
        }
    } else {
        None
    };
    let ending = if encrypt { ENCRYPTED } else { PLAIN };
    let Some(path) = choose_target(safe, ending).await else {
        return;
    };
    let secrets = secrets.unwrap_or_default();
    let key_files = secrets.key_files();
    let transfer = &safe.library.transfer;
    let result = match passphrase {
        Some(passphrase) => {
            let contents = Contents { package, secrets };
            let export = transfer.export_encrypted(contents, passphrase, path.clone());
            export.await
        }
        None => transfer.export_plain(package, path.clone()).await,
    };
    if let Err(error) = result {
        return say_failed(safe, NOT_EXPORTED, &error);
    }
    safe.say(&format!("Exported to {}.", path.display()));
    if !key_files.is_empty() {
        let body = format!(
            "The credentials in it use these key files, which are not included. Copy them \
             yourself if the other computer needs them:\n\n{}",
            shorten(key_files).join("\n")
        );
        let dialog = dialogs::problem("The export is done", &body);
        safe.dialogs.show(dialog);
    }
}

/// Asks for the master password, also if the vault is open.
async fn take_secrets(safe: &Rc<Safe>, package: &Package, only_used: bool) -> Option<Secrets> {
    let mut note: Option<String> = None;
    loop {
        let form = Form::new(
            "Export credentials",
            "Enter the master password of the vault again to export credentials and API tokens.",
            note.as_deref(),
            "Continue",
        );
        let entry = form.add("Master password", false);
        let answer = safe.ask(form.dialog, false).await;
        let master = dialogs::take_text(&entry);
        if answer != CONTINUE {
            return None;
        }
        let result = async {
            if safe.vault.status() != Status::Open {
                safe.vault.unlock(master.clone()).await?;
                safe.changed();
            }
            let credentials = if only_used {
                package.used_credentials()
            } else {
                let all = safe.vault.list().ok_or(VaultError::Locked)?;
                let mut wanted = package.used_credentials();
                wanted.extend(all.into_iter().map(|(id, _)| id));
                wanted
            };
            let servers = package.servers.iter().flatten();
            let servers = servers.map(|server| server.id).collect();
            safe.vault.take_out(credentials, servers, master).await
        };
        match result.await {
            Ok(secrets) => return Some(secrets),
            Err(error) => note = Some(error.to_string()),
        }
    }
}

async fn new_passphrase(safe: &Rc<Safe>) -> Option<SecretString> {
    let mut note: Option<String> = None;
    loop {
        let form = Form::new(
            "Choose a passphrase",
            &format!(
                "The file can only be opened with it. Use at least {MIN_PASSPHRASE} characters, \
                 and not the master password of the vault. It cannot be recovered."
            ),
            note.as_deref(),
            "Continue",
        );
        let passphrase = form.add("Passphrase", false);
        let repeated = form.add("Repeat the passphrase", false);
        let answer = safe.ask(form.dialog, false).await;
        let [passphrase, repeated] = [passphrase, repeated].map(|entry| dialogs::take_text(&entry));
        if answer != CONTINUE {
            return None;
        }
        if passphrase.expose_secret() != repeated.expose_secret() {
            note = Some("The two entries are not the same.".into());
            continue;
        }
        let transfer = &safe.library.transfer;
        match transfer.check_passphrase(&passphrase).await {
            Ok(()) => return Some(passphrase),
            Err(error) => note = Some(error.to_string()),
        }
    }
}

/// Where to write the export. Asks before a file is replaced.
async fn choose_target(safe: &Rc<Safe>, ending: &str) -> Option<PathBuf> {
    let day = glib::DateTime::now_local().and_then(|now| now.format("%Y-%m-%d"));
    let day = day.map_or(String::new(), |day| format!("-{day}"));
    let chooser = gtk::FileDialog::builder()
        .title("Export to")
        .initial_name(format!("ropewalk{day}.{ending}"))
        .build();
    let window = safe.dialogs.window();
    // An error means that nothing was chosen.
    let file = chooser.save_future(window.as_ref()).await.ok()?;
    let path = file.path()?;
    if path.extension().is_some_and(|other| other == ending) {
        return Some(path);
    }
    let mut path = path.into_os_string();
    path.push(format!(".{ending}"));
    let path = PathBuf::from(path);
    // The system only asked about the name without the ending.
    if path.exists() {
        let body = format!("{} exists already.", path.display());
        let dialog = dialogs::confirm("Replace this file?", &body, "Replace", || ());
        if safe.ask(dialog, false).await != CONTINUE {
            return None;
        }
    }
    Some(path)
}

// Import

const CHOICES: [(Choice, &str); 3] = [
    (Choice::Mine, "Keep mine"),
    (Choice::Imported, "Use the imported one"),
    (Choice::Both, "Keep both"),
];

fn choice_list(both: bool) -> gtk::DropDown {
    let names: Vec<_> = CHOICES.iter().map(|(_, name)| *name).collect();
    drop_down(&names[..if both { 3 } else { 2 }])
}

fn chosen(list: &gtk::DropDown) -> Choice {
    let choice = CHOICES.get(list.selected() as usize);
    choice.map_or(Choice::Mine, |(choice, _)| *choice)
}

fn kind(entry: &Entry) -> &'static str {
    match entry.key {
        EntryKey::Item(_) if entry.is_folder => "Folder",
        EntryKey::Item(_) => "Connection",
        EntryKey::Template(_) => "Template",
        EntryKey::Set(_) => "Highlight set",
        EntryKey::Server(_) => "Inventory server",
        EntryKey::Credential(_) => "Credential",
        EntryKey::Token(_) => "API token",
        EntryKey::Setting(_) => "Setting",
    }
}

fn change(change: &Change) -> String {
    match change {
        Change::What(what) => (*what).to_owned(),
        Change::Setting(Field::Commands) => "commands after login".into(),
        Change::Setting(field) => words::field(*field).to_lowercase(),
        Change::Value {
            what,
            mine,
            imported,
        } => format!("{what} (mine: {mine}, imported: {imported})"),
    }
}

/// One line for each kind: "Connections: 3 new, 1 in conflict, 12 identical"
fn summary(entries: &[Entry]) -> String {
    let mut kinds: Vec<(&str, [usize; 3])> = Vec::new();
    for entry in entries {
        let kind = kind(entry);
        let at = kinds.iter().position(|(other, _)| *other == kind);
        let at = at.unwrap_or_else(|| {
            kinds.push((kind, [0; 3]));
            kinds.len() - 1
        });
        kinds[at].1[match entry.state {
            State::New => 0,
            State::Conflict => 1,
            State::Same => 2,
        }] += 1;
    }
    let lines = kinds.into_iter().map(|(kind, counts)| {
        let words = ["new", "in conflict", "identical"];
        let parts = counts.iter().zip(words).filter(|(count, _)| **count > 0);
        let parts: Vec<_> = parts
            .map(|(count, word)| format!("{count} {word}"))
            .collect();
        format!("{kind}s: {}", parts.join(", "))
    });
    lines.collect::<Vec<_>>().join("\n")
}

struct ImportFields {
    dialog: adw::AlertDialog,
    plan: Plan,
    current: Current,
    all: gtk::DropDown,
    each: RefCell<Vec<(EntryKey, gtk::DropDown)>>,
    /// While all are set together.
    is_filling: Cell<bool>,
    result: gtk::Label,
    error: gtk::Label,
}

impl ImportFields {
    fn new(name: &str, plan: Plan, current: Current) -> Rc<Self> {
        let heading = format!("Import “{name}”");
        let dialog = adw::AlertDialog::new(
            Some(&heading),
            Some("This is what the file contains. Nothing is changed before you confirm."),
        );
        dialog.add_responses(&[
            (CANCEL, "Cancel"),
            (REPLACE, "Replace everything…"),
            (CONTINUE, "Import"),
        ]);
        dialog.set_response_appearance(REPLACE, adw::ResponseAppearance::Destructive);
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(CONTINUE));
        dialog.set_close_response(CANCEL);
        let fields = Rc::new(Self {
            dialog,
            plan,
            current,
            all: choice_list(true),
            each: RefCell::default(),
            is_filling: Cell::default(),
            result: note(""),
            error: error_label(),
        });
        fields.arrange();
        fields.refresh();
        fields
    }

    fn arrange(self: &Rc<Self>) {
        let all = content();
        let entries = &self.plan.entries;
        let summary = note(&summary(entries));
        summary.remove_css_class("secondary");
        all.append(&summary);
        let missing = self.plan.missing_key_files();
        if !missing.is_empty() {
            all.append(&note(&format!(
                "These key files are not on this computer: {}. Copy them there before you connect.",
                words::list(&shorten(missing))
            )));
        }
        let weak = self.plan.weak_places();
        if !weak.is_empty() {
            all.append(&note(&format!(
                "Weak or insecure SSH methods are allowed in: {}. Check whether you want that.",
                words::list(&shorten(weak))
            )));
        }
        let of = |state| entries.iter().filter(move |entry| entry.state == state);
        let conflicts = of(State::Conflict).count();
        if conflicts > 0 {
            let row = gtk::Box::builder().spacing(8).build();
            let label = gtk::Label::builder()
                .label("For all conflicts")
                .mnemonic_widget(&self.all)
                .build();
            row.append(&label);
            row.append(&self.all);
            all.append(&row);
        }
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["credentials"])
            .build();
        list.update_property(&[gtk::accessible::Property::Label("Entries in the file")]);
        let changing = of(State::Conflict).chain(of(State::New));
        let total = changing.clone().count();
        for entry in changing.take(SHOWN) {
            list.append(&self.row(entry));
        }
        if total > 0 {
            all.append(&scrolled(&list, 220));
        }
        if total > SHOWN {
            let mut text = format!("{} more are not listed.", total - SHOWN);
            if conflicts > SHOWN {
                text += " The choice for all conflicts applies to them.";
            }
            all.append(&note(&text));
        }
        all.append(&self.result);
        all.append(&self.error);
        self.dialog.set_extra_child(Some(&all));

        let weak = Rc::downgrade(self);
        self.all.connect_selected_notify(move |list| {
            let Some(fields) = weak.upgrade() else { return };
            fields.is_filling.set(true);
            let choice = chosen(list);
            for (key, list) in &*fields.each.borrow() {
                let is_possible = choice != Choice::Both || key.can_keep_both();
                let at = CHOICES.iter().position(|(other, _)| *other == choice);
                // Mine stays if there cannot be two.
                let at = at.filter(|_| is_possible).unwrap_or(0);
                list.set_selected(at as u32);
            }
            fields.is_filling.set(false);
            fields.refresh();
        });
    }

    fn row(self: &Rc<Self>, entry: &Entry) -> gtk::Box {
        let row = gtk::Box::builder().spacing(8).build();
        let text = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .hexpand(true)
            .build();
        let title = note(&format!("{}: {}", kind(entry), entry.name));
        title.remove_css_class("secondary");
        text.append(&title);
        row.append(&text);
        if entry.state != State::Conflict {
            row.append(&note("New"));
            return row;
        }
        let changes: Vec<_> = entry.changes.iter().map(change).collect();
        text.append(&note(&format!("Different: {}", changes.join(", "))));
        let list = choice_list(entry.key.can_keep_both());
        list.set_valign(gtk::Align::Center);
        let name = format!("Choice for {}", entry.name);
        list.update_property(&[gtk::accessible::Property::Label(&name)]);
        let weak = Rc::downgrade(self);
        list.connect_selected_notify(move |_| {
            if let Some(fields) = weak.upgrade()
                && !fields.is_filling.get()
            {
                fields.refresh();
            }
        });
        row.append(&list);
        self.each.borrow_mut().push((entry.key, list));
        row
    }

    fn decisions(&self) -> Decisions {
        let each = self.each.borrow();
        let each: HashMap<_, _> = each.iter().map(|(key, l)| (*key, chosen(l))).collect();
        Decisions {
            all: chosen(&self.all),
            each,
            replace: false,
        }
    }

    fn refresh(&self) {
        let result = self.plan.merge(&self.decisions(), &self.current);
        let (is_possible, remark, error) = match result {
            Ok(merged) if merged.is_empty() => {
                (false, "With these choices, nothing changes.", String::new())
            }
            Ok(_) => (true, "", String::new()),
            Err(error) => (false, "", error.to_string()),
        };
        self.dialog.set_response_enabled(CONTINUE, is_possible);
        for (label, text) in [(&self.result, remark), (&self.error, &error)] {
            label.set_label(text);
            label.set_visible(!text.is_empty());
        }
    }
}

/// Reads a file, and asks for its passphrase if it has one.
async fn read_file(safe: &Rc<Safe>, path: PathBuf) -> Option<Contents> {
    let transfer = &safe.library.transfer;
    let received = match transfer.receive(path).await {
        Ok(received) => received,
        Err(error) => {
            say_failed(safe, NOT_IMPORTED, &error);
            return None;
        }
    };
    let mut note: Option<String> = None;
    loop {
        let passphrase = if received.is_encrypted() {
            let form = Form::new(
                "Open the export",
                "Enter the passphrase that was chosen for this file.",
                note.as_deref(),
                "Open",
            );
            let entry = form.add("Passphrase", false);
            let answer = safe.ask(form.dialog, false).await;
            let passphrase = dialogs::take_text(&entry);
            if answer != CONTINUE {
                return None;
            }
            Some(passphrase)
        } else {
            None
        };
        match transfer.open(received.clone(), passphrase).await {
            Ok(contents) => return Some(contents),
            Err(error @ TransferError::NotOpened) => note = Some(error.to_string()),
            Err(error) => {
                say_failed(safe, NOT_IMPORTED, &error);
                return None;
            }
        }
    }
}

async fn run_import(safe: &Rc<Safe>) {
    let chooser = gtk::FileDialog::builder()
        .title("Import from")
        .filters(&file_filters())
        .build();
    let window = safe.dialogs.window();
    // An error means that nothing was chosen.
    let Ok(file) = chooser.open_future(window.as_ref()).await else {
        return;
    };
    let Some(path) = file.path() else { return };
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let name = name.into_owned();
    let Some(contents) = read_file(safe, path).await else {
        return;
    };
    let result = async {
        let mut current = safe.library.current().await?;
        if safe.library.transfer.needs_vault(&contents, &current) {
            if !safe.open(false).await {
                return Ok(None);
            }
            current = safe.library.current().await?;
        }
        Ok(Some(current))
    };
    let current = match result.await {
        Ok(Some(current)) => current,
        Ok(None) => {
            safe.say("Nothing was imported, because this import needs the vault.");
            return;
        }
        Err(error) => return say_failed(safe, NOT_IMPORTED, &error),
    };
    let plan = Plan::new(contents.clone(), &current);
    let fields = ImportFields::new(&name, plan, current);
    // It shows names of credentials, so it closes when the vault is locked.
    let decisions = match safe
        .ask_while_open(fields.dialog.clone(), false)
        .await
        .as_str()
    {
        CONTINUE => fields.decisions(),
        REPLACE => {
            if !confirm_replace(safe, &contents).await {
                return;
            }
            Decisions {
                replace: true,
                ..Decisions::default()
            }
        }
        _ => return,
    };
    let commands = match fields.plan.merge(&decisions, &fields.current) {
        Ok(merged) => merged.commands,
        Err(error) => return say_failed(safe, NOT_IMPORTED, &error),
    };
    let confirmed = if commands.is_empty() {
        Vec::new()
    } else {
        match confirm_commands(safe, &commands).await {
            Some(confirmed) => confirmed,
            None => return,
        }
    };
    let off = commands.len() - confirmed.len();
    let result = safe.library.import(&fields.plan, &decisions, &confirmed);
    let result = result.await;
    // Also reads the settings of the vault, and syncs new servers.
    safe.load().await;
    match result {
        Ok(()) => safe.say(&match off {
            0 => format!("Imported “{name}”."),
            _ => format!(
                "Imported “{name}”. Commands after login are switched off in {}.",
                words::count(off, "place")
            ),
        }),
        Err(error) => say_failed(safe, NOT_IMPORTED, &error),
    }
}

async fn confirm_replace(safe: &Rc<Safe>, contents: &Contents) -> bool {
    let package = &contents.package;
    let kinds = [
        (package.tree.is_some(), "local connections and folders"),
        (package.templates.is_some(), "templates"),
        (package.sets.is_some(), "highlight sets"),
        (package.servers.is_some(), "inventory servers"),
        (package.settings.is_some(), "settings"),
        (contents.secrets.credentials() > 0, "credentials"),
    ];
    let kinds = kinds.into_iter().filter(|(is_there, _)| *is_there);
    let kinds: Vec<_> = kinds.map(|(_, name)| name.to_owned()).collect();
    let body = format!(
        "All {} in Ropewalk are deleted, and those from the file take their place. Everything else \
         stays. “Undo import” in the File menu brings them back.",
        words::list(&kinds)
    );
    let dialog = dialogs::confirm("Replace everything?", &body, "Replace", || ());
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Destructive);
    dialog.set_default_response(Some(CANCEL));
    safe.ask(dialog, false).await == CONTINUE
}

/// Returns the places whose commands may be sent, or `None` to import nothing.
async fn confirm_commands(safe: &Rc<Safe>, commands: &[CommandsAt]) -> Option<Vec<CommandsPlace>> {
    let dialog = adw::AlertDialog::new(
        Some("Commands after login"),
        Some(
            "The file contains commands that run on your servers after each login. Tick those that \
             you have checked. The others are imported, but stay switched off until you allow them \
             in the edit dialog.",
        ),
    );
    dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Import")]);
    dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
    dialog.set_close_response(CANCEL);
    let list = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(4)
        .build();
    let mut checks = Vec::new();
    for at in commands.iter().take(SHOWN) {
        let name = note(&at.name);
        name.remove_css_class("secondary");
        let check = gtk::CheckButton::builder().child(&name).build();
        check.update_property(&[gtk::accessible::Property::Label(&at.name)]);
        let lines = note(&at.lines.join("\n"));
        lines.add_css_class("monospace");
        lines.set_wrap_mode(gtk::pango::WrapMode::WordChar);
        lines.set_margin_start(28);
        lines.set_margin_bottom(6);
        list.append(&check);
        list.append(&lines);
        checks.push((check, at.place.clone()));
    }
    let all = content();
    all.append(&scrolled(&list, 260));
    if commands.len() > SHOWN {
        let more = commands.len() - SHOWN;
        all.append(&note(&format!("{more} more are not listed and stay off.")));
    }
    dialog.set_extra_child(Some(&all));
    if safe.ask(dialog, false).await != CONTINUE {
        return None;
    }
    let ticked = checks.into_iter().filter(|(check, _)| check.is_active());
    Some(ticked.map(|(_, place)| place).collect())
}

// Undo

async fn run_undo(safe: &Rc<Safe>) {
    safe.library.look_for_import().await;
    safe.changed();
    let Some(last) = safe.library.last_import() else {
        return say_failed(safe, "Nothing was undone", &TransferError::NothingToUndo);
    };
    let body = if last.is_changed {
        "Everything that the last import changed goes back to how it was before.\n\nSomething was \
         changed there since the import. Those changes will be lost as well."
    } else {
        "Everything that the last import changed goes back to how it was before."
    };
    let dialog = dialogs::confirm("Undo the import?", body, "Undo import", || ());
    if last.is_changed {
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Destructive);
        dialog.set_default_response(Some(CANCEL));
    }
    if safe.ask(dialog, false).await != CONTINUE {
        return;
    }
    let result = safe.library.undo_import().await;
    safe.load().await;
    match result {
        Ok(()) => safe.say("The import was undone."),
        Err(error) => say_failed(safe, "The import was not undone", &error),
    }
}
