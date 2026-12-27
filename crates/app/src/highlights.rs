//! The dialogs for highlight sets.

use std::cell::{Cell, RefCell};
use std::rc::Rc;

use adw::prelude::*;
use gtk::{glib, pango};
use ropewalk_core::highlight::{
    HighlightSet, Included, Ink, MAX_RULES, Restore, Rule, RuleError, SetError, included_state,
    restore_included,
};
use ropewalk_core::tree::Id;

use crate::dialogs::{self, CANCEL, CONTINUE};
use crate::edit_dialog::{drop_down, entry, grid_row, note};
use crate::safe::Safe;
use crate::style::{self, Terminal};
use crate::words;

const SAMPLE: &str = "\
GigabitEthernet1/0/1 is up, line protocol is up (connected)
GigabitEthernet1/0/2 is down, line protocol is down (err-disabled)
     12 input errors, 0 CRC, 0 frame, 0 overrun, 0 ignored
%LINK-3-UPDOWN: Interface GigabitEthernet1/0/2, changed state to down";

/// The answer "Add as a copy".
const COPY: &str = "copy";

// List

struct Manager {
    safe: Rc<Safe>,
    list: gtk::ListBox,
    ids: RefCell<Vec<Id>>,
    new: gtk::Button,
    edit: gtk::Button,
    duplicate: gtk::Button,
    delete: gtk::Button,
    /// Brings back the included set.
    restore: gtk::Button,
}

/// Shows all highlight sets.
pub fn show(safe: &Rc<Safe>) {
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        if safe.library.highlight_problem().is_some() {
            // The file may have been repaired in the meantime.
            safe.library.load_highlights().await;
        }
        match safe.library.highlight_problem() {
            Some(problem) => {
                let heading = "The highlight sets cannot be used";
                safe.ask(dialogs::problem(heading, &problem), false).await;
            }
            None => manage(&safe).await,
        }
    });
}

async fn manage(safe: &Rc<Safe>) {
    let dialog = adw::AlertDialog::new(
        Some("Highlight sets"),
        Some(
            "A highlight set colours words in the output of a session. Choose one in the settings \
             of a folder or connection.",
        ),
    );
    dialog.add_responses(&[(CANCEL, "Close")]);
    dialog.set_close_response(CANCEL);
    let button = |label: &str| gtk::Button::builder().label(label).build();
    let manager = Rc::new(Manager {
        safe: safe.clone(),
        list: gtk::ListBox::builder().css_classes(["credentials"]).build(),
        ids: RefCell::default(),
        new: button("New…"),
        edit: button("Edit…"),
        duplicate: button("Duplicate…"),
        delete: button("Delete…"),
        restore: button(""),
    });
    manager
        .list
        .update_property(&[gtk::accessible::Property::Label("Highlight sets")]);
    let empty = note("No highlight sets yet.");
    empty.set_margin_top(24);
    empty.set_margin_bottom(24);
    empty.set_xalign(0.5);
    manager.list.set_placeholder(Some(&empty));
    let scrolled = gtk::ScrolledWindow::builder()
        .child(&manager.list)
        .min_content_height(180)
        .max_content_height(180)
        .has_frame(true)
        .build();
    let buttons = gtk::Box::builder().spacing(6).build();
    for button in [
        &manager.new,
        &manager.edit,
        &manager.duplicate,
        &manager.delete,
    ] {
        buttons.append(button);
    }
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .width_request(420)
        .build();
    content.append(&scrolled);
    content.append(&buttons);
    manager.restore.set_halign(gtk::Align::Start);
    content.append(&manager.restore);
    dialog.set_extra_child(Some(&content));

    manager.refresh(None);
    let weak = Rc::downgrade(&manager);
    manager.list.connect_row_selected(move |_, _| {
        if let Some(manager) = weak.upgrade() {
            manager.enable();
        }
    });
    manager.list.set_activate_on_single_click(false);
    let weak = Rc::downgrade(&manager);
    manager.list.connect_row_activated(move |_, _| {
        if let Some(manager) = weak.upgrade() {
            manager.edit_selected();
        }
    });
    let connect = |button: &gtk::Button, run: fn(&Rc<Manager>)| {
        let weak = Rc::downgrade(&manager);
        button.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                run(&manager);
            }
        });
    };
    connect(&manager.new, |manager| {
        manager.open(
            "New highlight set",
            HighlightSet {
                id: Id::new_v4(),
                name: String::new(),
                rules: vec![new_rule()],
            },
        );
    });
    connect(&manager.edit, |manager| manager.edit_selected());
    connect(&manager.duplicate, |manager| {
        if let Some(mut set) = manager.selected() {
            set.id = Id::new_v4();
            set.name = format!("{} (copy)", set.name);
            manager.open("Duplicate highlight set", set);
        }
    });
    connect(&manager.delete, |manager| {
        let manager = manager.clone();
        glib::spawn_future_local(async move { manager.delete_selected().await });
    });
    connect(&manager.restore, |manager| {
        let manager = manager.clone();
        glib::spawn_future_local(async move { manager.restore_included().await });
    });
    let row = manager.list.selected_row().and_upcast::<gtk::Widget>();
    dialog.set_focus(Some(row.as_ref().unwrap_or(manager.new.upcast_ref())));
    // Keeps the manager until the dialog is closed.
    safe.ask(dialog, false).await;
}

impl Manager {
    fn selected(&self) -> Option<HighlightSet> {
        let row = self.list.selected_row()?;
        let id = self.ids.borrow().get(row.index() as usize).copied()?;
        let mut sets = self.safe.library.highlight_sets().into_iter();
        sets.find(|set| set.id == id)
    }

    fn enable(&self) {
        let selected = self.list.selected_row().is_some();
        for button in [&self.edit, &self.duplicate, &self.delete] {
            button.set_sensitive(selected);
        }
    }

    /// Shows the sets and selects this one, or the first one.
    fn refresh(&self, select: Option<Id>) {
        // Not `remove_all`, which also removes the text for an empty list.
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        let library = &self.safe.library;
        let sets = library.highlight_sets();
        self.ids.replace(sets.iter().map(|set| set.id).collect());
        let tree = library.tree();
        for set in &sets {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .build();
            let templates = library.templates_where(|template| template.uses_highlight(set.id));
            let servers = library.servers_where(|settings| settings.uses_highlight(set.id));
            let uses = tree.uses_of_highlight(set.id).len() + templates.len() + servers.len();
            let uses = match uses {
                0 => "not used".to_owned(),
                uses => format!("chosen in {}", words::count(uses, "place")),
            };
            let rules = words::count(set.rules.len(), "rule");
            for (text, class) in [
                (set.name.clone(), "title"),
                (format!("{rules}, {uses}"), "secondary"),
            ] {
                let label = gtk::Label::builder()
                    .label(text)
                    .xalign(0.0)
                    .ellipsize(pango::EllipsizeMode::End)
                    .css_classes([class])
                    .build();
                row.append(&label);
            }
            self.list.append(&row);
        }
        let at = sets.iter().position(|set| Some(set.id) == select);
        let row = self.list.row_at_index(at.unwrap_or(0) as i32);
        self.list.select_row(row.as_ref());
        self.enable();
        self.show_restore(included_state(&sets));
    }

    fn show_restore(&self, state: Included) {
        let name = HighlightSet::cisco_ios_xe().name;
        // Only for a changed set, there is a question first.
        let more = if state == Included::Changed {
            "…"
        } else {
            ""
        };
        self.restore.set_label(&format!("Restore “{name}”{more}"));
        self.restore.set_sensitive(state != Included::Unchanged);
        self.restore.set_tooltip_text(Some(match state {
            Included::Unchanged => "The included set is there and was not changed",
            Included::Changed => "The set is not the same as in this version of Ropewalk",
            Included::Missing => "Adds the included set again. Your own sets stay as they are",
        }));
    }

    async fn restore_included(&self) {
        let library = &self.safe.library;
        let included = HighlightSet::cisco_ios_xe();
        let sets = library.highlight_sets();
        let mut how = Restore::Replace;
        if included_state(&sets) == Included::Changed {
            let current = sets.iter().find(|set| set.id == included.id);
            let current = current.map_or(included.name.as_str(), |set| &set.name);
            let heading = format!("Restore the highlight set “{}”?", included.name);
            let body = format!(
                "“{current}” is not the same as the set in this version of Ropewalk.\n\n\
                 If you replace it, your changes to it are lost, and everything that uses it \
                 gets the original rules. You cannot undo this.\n\n\
                 As a copy, the original is added as another set, and nothing uses it yet."
            );
            let dialog = adw::AlertDialog::new(Some(&heading), Some(&body));
            dialog.add_responses(&[
                (CANCEL, "Cancel"),
                (COPY, "Add as a copy"),
                (CONTINUE, "Replace"),
            ]);
            dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Destructive);
            dialog.set_default_response(Some(CANCEL));
            dialog.set_close_response(CANCEL);
            how = match self.safe.ask(dialog, true).await.as_str() {
                CONTINUE => Restore::Replace,
                COPY => Restore::Copy,
                _ => return,
            };
        }
        let mut sets = library.highlight_sets();
        let id = restore_included(&mut sets, how);
        if self.save(sets).await {
            self.safe.say("Restored the highlight set.");
        }
        self.refresh_and_focus(Some(id));
    }

    /// The row and the button that had the keyboard are gone or were disabled
    /// for a moment. Without a focus, Escape would not close the dialog.
    fn refresh_and_focus(&self, select: Option<Id>) {
        self.refresh(select);
        match self.list.selected_row() {
            Some(row) => row.grab_focus(),
            None => self.new.grab_focus(),
        };
    }

    fn edit_selected(self: &Rc<Self>) {
        if let Some(set) = self.selected() {
            self.open("Edit highlight set", set);
        }
    }

    /// Edits a set and saves it, as a new one if its ID is new.
    fn open(self: &Rc<Self>, heading: &'static str, mut set: HighlightSet) {
        let manager = self.clone();
        glib::spawn_future_local(async move {
            let library = &manager.safe.library;
            loop {
                let mut sets = library.highlight_sets();
                let at = sets.iter().position(|other| other.id == set.id);
                let mut others = sets.clone();
                others.retain(|other| other.id != set.id);
                let editor = Editor::new(heading, set, others, &manager.safe);
                let answer = manager.safe.ask(editor.dialog.clone(), true).await;
                if answer != CONTINUE {
                    return;
                }
                set = editor.set();
                match at {
                    Some(at) => sets[at] = set.clone(),
                    None => sets.push(set.clone()),
                }
                if manager.save(sets).await {
                    manager.refresh_and_focus(Some(set.id));
                    return;
                }
                manager.refresh_and_focus(Some(set.id));
                if library.highlight_problem().is_some() {
                    return;
                }
                // Once more, so that the changes are not lost.
            }
        });
    }

    /// After a problem, the sets are what the file contains now.
    async fn save(&self, sets: Vec<HighlightSet>) -> bool {
        let library = &self.safe.library;
        let Err(error) = library.save_highlights(sets).await else {
            return true;
        };
        library.load_highlights().await;
        let heading = "The highlight sets were not saved";
        let dialog = dialogs::problem(heading, &error.to_string());
        self.safe.ask(dialog, true).await;
        false
    }

    async fn delete_selected(&self) {
        let Some(set) = self.selected() else { return };
        let library = &self.safe.library;
        if let Some(problem) = library.uses_problem() {
            let text = format!(
                "{problem}\n\nWithout this file, it is not known where this \
                 set is used, so it cannot be deleted now."
            );
            let dialog = dialogs::problem("The highlight set cannot be deleted", &text);
            self.safe.ask(dialog, true).await;
            return;
        }
        let tree = library.tree();
        let uses = tree.uses_of_highlight(set.id);
        let templates = library.templates_where(|template| template.uses_highlight(set.id));
        let servers = library.servers_where(|settings| settings.uses_highlight(set.id));
        let used = !uses.is_empty() || !templates.is_empty() || !servers.is_empty();
        let mut body = String::new();
        if used {
            body += "It is chosen in:\n";
            body += &words::uses(&tree, &uses, &templates, &servers);
            body +=
                "\nThese will have no highlighting, and neither will what inherits from them.\n";
        }
        body += if set.id == HighlightSet::cisco_ios_xe().id {
            "You can restore this set as it came with Ropewalk, but not your changes to it, and \
             not where it is chosen."
        } else {
            "You cannot undo this."
        };
        let heading = format!("Delete the highlight set “{}”?", set.name);
        let dialog = dialogs::delete(&heading, &body, || {});
        dialog.set_default_response(Some(CANCEL));
        if self.safe.ask(dialog, true).await != CONTINUE {
            return;
        }
        // The connections first: if they cannot be saved, nothing is lost.
        if used && !library.forget_highlight(set.id).await {
            return;
        }
        let mut sets = library.highlight_sets();
        sets.retain(|other| other.id != set.id);
        if self.save(sets).await {
            self.safe.say("Deleted the highlight set.");
        }
        self.refresh_and_focus(None);
    }
}

// One set

fn new_rule() -> Rule {
    Rule {
        whole_word: true,
        text: Some(Ink::Red),
        ..Rule::default()
    }
}

struct Editor {
    dialog: adw::AlertDialog,
    id: Id,
    /// Their names are taken.
    others: Vec<HighlightSet>,
    look: &'static Terminal,
    name: gtk::Entry,
    rules: RefCell<Vec<Rule>>,
    list: gtk::ListBox,
    add: gtk::Button,
    remove: gtk::Button,
    up: gtk::Button,
    down: gtk::Button,
    /// The fields of the selected rule.
    fields: gtk::Grid,
    pattern: gtk::Entry,
    regex: gtk::CheckButton,
    whole_word: gtk::CheckButton,
    match_case: gtk::CheckButton,
    bold: gtk::CheckButton,
    text: gtk::DropDown,
    background: gtk::DropDown,
    sample: gtk::TextView,
    error: gtk::Label,
    /// The fields are being filled by us, not by the user.
    filling: Cell<bool>,
}

fn icon_button(icon: &str, name: &str) -> gtk::Button {
    let button = gtk::Button::builder()
        .icon_name(icon)
        .tooltip_text(name)
        .build();
    button.update_property(&[gtk::accessible::Property::Label(name)]);
    button
}

fn ink_list() -> gtk::DropDown {
    let mut names = vec!["Unchanged"];
    names.extend(Ink::ALL.map(words::ink));
    let list = drop_down(&names);
    list.set_enable_search(false);
    list
}

fn chosen_ink(list: &gtk::DropDown) -> Option<Ink> {
    let at = (list.selected() as usize).checked_sub(1)?;
    Ink::ALL.get(at).copied()
}

fn choose_ink(list: &gtk::DropDown, ink: Option<Ink>) {
    list.set_selected(ink.map_or(0, |ink| u32::from(ink.number()) + 1));
}

impl Editor {
    fn new(heading: &str, set: HighlightSet, others: Vec<HighlightSet>, safe: &Safe) -> Rc<Self> {
        let dialog = adw::AlertDialog::new(Some(heading), None);
        dialog.add_responses(&[(CANCEL, "Cancel"), (CONTINUE, "Save")]);
        dialog.set_response_appearance(CONTINUE, adw::ResponseAppearance::Suggested);
        dialog.set_default_response(Some(CONTINUE));
        dialog.set_close_response(CANCEL);
        let scheme = safe.library.default_scheme();
        let check = |label: &str| gtk::CheckButton::builder().label(label).build();
        let editor = Rc::new(Self {
            dialog,
            id: set.id,
            others,
            look: style::terminal(scheme),
            name: entry(&set.name),
            rules: RefCell::new(set.rules),
            list: gtk::ListBox::builder()
                .css_classes(["rules", "sample"])
                .build(),
            add: icon_button("list-add-symbolic", "Add a rule"),
            remove: icon_button("list-remove-symbolic", "Remove the rule"),
            up: icon_button("go-up-symbolic", "Move the rule up"),
            down: icon_button("go-down-symbolic", "Move the rule down"),
            fields: gtk::Grid::builder()
                .column_spacing(12)
                .row_spacing(8)
                .build(),
            pattern: entry(""),
            regex: check("Regular expression"),
            whole_word: check("Whole word"),
            match_case: check("Match case"),
            bold: check("Bold"),
            text: ink_list(),
            background: ink_list(),
            sample: gtk::TextView::builder()
                .wrap_mode(gtk::WrapMode::WordChar)
                .accepts_tab(false)
                .top_margin(6)
                .bottom_margin(6)
                .left_margin(8)
                .right_margin(8)
                .css_classes(["sample", "monospace"])
                .build(),
            error: note(""),
            filling: Cell::default(),
        });
        style::set_scheme(&editor.list, scheme);
        style::set_scheme(&editor.sample, scheme);
        editor.arrange();
        editor.show_rules(0);
        editor.follow_changes();
        let first = if editor.name.text().is_empty() {
            &editor.name
        } else {
            &editor.pattern
        };
        editor.dialog.set_focus(Some(first));
        editor
    }

    fn arrange(&self) {
        let label = |widget: &gtk::Widget, text: &str| {
            widget.update_property(&[gtk::accessible::Property::Label(text)]);
        };
        label(self.list.upcast_ref(), "Rules");
        label(self.sample.upcast_ref(), "Sample text");
        self.error.set_css_classes(&["error"]);
        self.sample.buffer().set_text(SAMPLE);
        self.pattern.set_placeholder_text(Some("Text to look for"));

        let top = gtk::Grid::builder().column_spacing(12).build();
        grid_row(&top, 0, "Name", self.name.upcast_ref());

        let rules = gtk::ScrolledWindow::builder()
            .child(&self.list)
            .min_content_height(112)
            .max_content_height(112)
            .hexpand(true)
            .has_frame(true)
            .build();
        let empty = gtk::Label::new(Some("No rules yet."));
        empty.set_margin_top(12);
        self.list.set_placeholder(Some(&empty));
        let buttons = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .build();
        for button in [&self.add, &self.remove, &self.up, &self.down] {
            button.add_css_class("flat");
            buttons.append(button);
        }
        let middle = gtk::Box::builder().spacing(6).build();
        middle.append(&rules);
        middle.append(&buttons);

        let how = gtk::Box::builder().spacing(12).build();
        for check in [&self.whole_word, &self.match_case, &self.regex] {
            how.append(check);
        }
        let colors = gtk::Box::builder().spacing(8).build();
        self.background
            .update_property(&[gtk::accessible::Property::Label("Background colour")]);
        colors.append(&self.text);
        colors.append(&gtk::Label::new(Some("on")));
        colors.append(&self.background);
        colors.append(&self.bold);
        grid_row(&self.fields, 0, "Look for", self.pattern.upcast_ref());
        grid_row(&self.fields, 1, "", how.upcast_ref());
        grid_row(&self.fields, 2, "Colour", colors.upcast_ref());

        let sample = gtk::ScrolledWindow::builder()
            .child(&self.sample)
            .min_content_height(92)
            .max_content_height(92)
            .has_frame(true)
            .build();
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(10)
            .width_request(500)
            .build();
        content.append(&top);
        content.append(&middle);
        content.append(&note(
            "Where several rules match the same text, the first one wins.",
        ));
        content.append(&self.fields);
        content.append(&note("Sample text, which you can change:"));
        content.append(&sample);
        content.append(&self.error);
        self.dialog.set_extra_child(Some(&content));
    }

    fn follow_changes(self: &Rc<Self>) {
        let run = |what: fn(&Rc<Self>)| {
            let weak = Rc::downgrade(self);
            move || {
                if let Some(editor) = weak.upgrade() {
                    what(&editor);
                }
            }
        };
        let changed = run(|editor| editor.read_fields());
        let refresh = run(|editor| editor.refresh());
        self.pattern.connect_changed({
            let changed = changed.clone();
            move |_| changed()
        });
        for check in [&self.regex, &self.whole_word, &self.match_case, &self.bold] {
            let changed = changed.clone();
            check.connect_toggled(move |_| changed());
        }
        for list in [&self.text, &self.background] {
            let changed = changed.clone();
            list.connect_selected_notify(move |_| changed());
        }
        self.name.connect_changed({
            let refresh = refresh.clone();
            move |_| refresh()
        });
        self.sample.buffer().connect_changed(move |_| refresh());
        let selected = run(|editor| {
            if !editor.filling.get() {
                editor.fill_fields();
                editor.refresh();
            }
        });
        self.list.connect_row_selected(move |_, _| selected());

        let connect = |button: &gtk::Button, what: fn(&Rc<Self>)| {
            let run = run(what);
            button.connect_clicked(move |_| run());
        };
        connect(&self.add, |editor| {
            let at = editor.selected().map_or(0, |at| at + 1);
            editor.rules.borrow_mut().insert(at, new_rule());
            editor.show_rules(at);
            editor.pattern.grab_focus();
        });
        connect(&self.remove, |editor| {
            if let Some(at) = editor.selected() {
                editor.rules.borrow_mut().remove(at);
                editor.show_rules(at);
            }
        });
        connect(&self.up, |editor| editor.move_rule(true));
        connect(&self.down, |editor| editor.move_rule(false));
    }

    fn selected(&self) -> Option<usize> {
        self.list.selected_row().map(|row| row.index() as usize)
    }

    fn move_rule(self: &Rc<Self>, up: bool) {
        let Some(at) = self.selected() else { return };
        let to = if up { at.checked_sub(1) } else { Some(at + 1) };
        let Some(to) = to.filter(|to| *to < self.rules.borrow().len()) else {
            return;
        };
        self.rules.borrow_mut().swap(at, to);
        self.show_rules(to);
    }

    /// Builds the list again and selects a rule, or the last one.
    fn show_rules(&self, select: usize) {
        self.filling.set(true);
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        let count = self.rules.borrow().len();
        for _ in 0..count {
            let label = gtk::Label::builder()
                .xalign(0.0)
                .ellipsize(pango::EllipsizeMode::End)
                .css_classes(["monospace"])
                .build();
            self.list.append(&label);
        }
        let last = count.saturating_sub(1);
        let row = self.list.row_at_index(select.min(last) as i32);
        self.list.select_row(row.as_ref());
        self.filling.set(false);
        self.fill_fields();
        self.refresh();
    }

    fn fill_fields(&self) {
        let rule = self
            .selected()
            .and_then(|at| self.rules.borrow().get(at).cloned());
        self.fields.set_sensitive(rule.is_some());
        let rule = rule.unwrap_or_default();
        self.filling.set(true);
        self.pattern.set_text(&rule.pattern);
        self.regex.set_active(rule.regex);
        self.whole_word.set_active(rule.whole_word);
        self.match_case.set_active(rule.match_case);
        self.bold.set_active(rule.bold);
        choose_ink(&self.text, rule.text);
        choose_ink(&self.background, rule.background);
        self.filling.set(false);
    }

    fn read_fields(&self) {
        if self.filling.get() {
            return;
        }
        let Some(at) = self.selected() else { return };
        if let Some(rule) = self.rules.borrow_mut().get_mut(at) {
            *rule = Rule {
                pattern: self.pattern.text().into(),
                regex: self.regex.is_active(),
                whole_word: self.whole_word.is_active(),
                match_case: self.match_case.is_active(),
                text: chosen_ink(&self.text),
                background: chosen_ink(&self.background),
                bold: self.bold.is_active(),
            };
        }
        self.refresh();
    }

    fn set(&self) -> HighlightSet {
        HighlightSet {
            id: self.id,
            name: self.name.text().trim().to_owned(),
            rules: self.rules.borrow().clone(),
        }
    }

    fn color(&self, ink: Ink) -> gtk::gdk::RGBA {
        style::color(self.look.palette[usize::from(ink.number())])
    }

    /// Shows the rules in their colours, the sample, and what is wrong.
    fn refresh(&self) {
        let set = self.set();
        let selected = self.selected();
        for (at, rule) in set.rules.iter().enumerate() {
            let row = self.list.row_at_index(at as i32);
            let Some(label) = row.and_then(|r| r.child()).and_downcast::<gtk::Label>() else {
                continue;
            };
            if rule.pattern.is_empty() {
                label.set_attributes(None);
                label.set_label("(new rule)");
            } else {
                label.set_attributes(Some(&self.attributes(rule)));
                label.set_label(&rule.pattern);
            }
        }
        self.add.set_sensitive(set.rules.len() < MAX_RULES);
        self.remove.set_sensitive(selected.is_some());
        self.up.set_sensitive(selected.is_some_and(|at| at > 0));
        self.down
            .set_sensitive(selected.is_some_and(|at| at + 1 < set.rules.len()));

        self.show_sample(&set);
        let name = set.name.to_lowercase();
        let taken = self
            .others
            .iter()
            .any(|other| other.name.trim().to_lowercase() == name);
        let result = match set.compile() {
            Ok(_) if taken => Err(SetError::SameName),
            result => result.map(drop),
        };
        self.dialog.set_response_enabled(CONTINUE, result.is_ok());
        let text = match result {
            // Not a mistake, only not filled in yet.
            Ok(())
            | Err(
                SetError::NoName
                | SetError::Rule {
                    error: RuleError::Empty,
                    ..
                },
            ) => String::new(),
            Err(error) => error.to_string(),
        };
        self.error.set_visible(!text.is_empty());
        self.error.set_label(&text);
    }

    fn attributes(&self, rule: &Rule) -> pango::AttrList {
        let list = pango::AttrList::new();
        let parts = |ink: Ink| {
            let color = self.color(ink);
            [color.red(), color.green(), color.blue()].map(|part| (part * 65535.0) as u16)
        };
        if let Some([r, g, b]) = rule.text.map(parts) {
            list.insert(pango::AttrColor::new_foreground(r, g, b));
        }
        if let Some([r, g, b]) = rule.background.map(parts) {
            list.insert(pango::AttrColor::new_background(r, g, b));
        }
        if rule.bold {
            list.insert(pango::AttrInt::new_weight(pango::Weight::Bold));
        }
        list
    }

    fn show_sample(&self, set: &HighlightSet) {
        let buffer = self.sample.buffer();
        let (start, end) = buffer.bounds();
        buffer.remove_all_tags(&start, &end);
        // Rules that are not finished must not hide what the others do.
        let mut set = set.clone();
        set.name = "Sample".into();
        set.rules.retain(|rule| rule.check().is_ok());
        let Ok(highlighter) = set.compile() else {
            return;
        };
        let table = buffer.tag_table();
        let mut old = Vec::new();
        table.foreach(|tag| old.push(tag.clone()));
        for tag in old {
            table.remove(&tag);
        }
        let tags: Vec<_> = set
            .rules
            .iter()
            .map(|rule| {
                let tag = gtk::TextTag::new(None);
                tag.set_foreground_rgba(rule.text.map(|ink| self.color(ink)).as_ref());
                tag.set_background_rgba(rule.background.map(|ink| self.color(ink)).as_ref());
                if rule.bold {
                    tag.set_weight(700);
                }
                table.add(&tag);
                tag
            })
            .collect();
        let text = buffer.text(&start, &end, true);
        let mut offset = 0;
        for line in text.split('\n') {
            for found in highlighter.find(line) {
                let place = |byte: usize| {
                    buffer.iter_at_offset(offset + line[..byte].chars().count() as i32)
                };
                buffer.apply_tag(
                    &tags[found.rule],
                    &place(found.range.start),
                    &place(found.range.end),
                );
            }
            offset += line.chars().count() as i32 + 1;
        }
    }
}
