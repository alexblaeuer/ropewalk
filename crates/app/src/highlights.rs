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

use crate::config_window::{
    ConfigWindow, Problem, Saving, choice_row, control_row, entry_row, explained_group, group,
    switch_row, wide_row,
};
use crate::dialogs::{self, CANCEL, CONTINUE};
use crate::edit_dialog::{drop_down, note, show_error};
use crate::help;
use crate::manager_window::{Item, ManagerWindow};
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
    window: Rc<ManagerWindow>,
    /// Brings back the included set.
    restore: gtk::Button,
    /// Says how the included set is now.
    included: adw::ActionRow,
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
    let window = ManagerWindow::new(
        "Highlight sets",
        "A highlight set colors words in the output of a session. Choose one in the settings of a \
         folder or connection.",
        "No highlight sets yet.",
    );
    let restore = gtk::Button::builder().valign(gtk::Align::Center).build();
    let name = HighlightSet::cisco_ios_xe().name;
    let manager = Rc::new(Manager {
        safe: safe.clone(),
        window: window.clone(),
        included: control_row(&format!("Included set “{name}”"), "", &restore),
        restore,
    });
    let run = |what: fn(&Rc<Manager>)| {
        let weak = Rc::downgrade(&manager);
        move || {
            if let Some(manager) = weak.upgrade() {
                what(&manager);
            }
        }
    };
    window.add_button(
        "New…",
        run(|manager| {
            let set = HighlightSet {
                id: Id::new_v4(),
                name: String::new(),
                rules: vec![new_rule()],
            };
            manager.open("New highlight set", set);
        }),
    );
    window.add_button_for_selected("Edit…", run(Manager::edit_selected));
    window.add_button_for_selected(
        "Duplicate…",
        run(|manager| {
            if let Some(mut set) = manager.selected() {
                set.id = Id::new_v4();
                set.name = format!("{} (copy)", set.name);
                manager.open("Duplicate highlight set", set);
            }
        }),
    );
    window.add_button_for_selected(
        "Delete…",
        run(|manager| {
            let manager = manager.clone();
            glib::spawn_future_local(async move { manager.delete_selected().await });
        }),
    );
    window.on_open(run(Manager::edit_selected));
    let restore = run(|manager| {
        let manager = manager.clone();
        glib::spawn_future_local(async move { manager.restore_included().await });
    });
    manager.restore.connect_clicked(move |_| restore());
    window.append(&group("", &[manager.included.upcast_ref()]));
    manager.refresh(None);
    // Keeps the manager until the window is closed.
    safe.ask(window, false).await;
}

impl Manager {
    fn selected(&self) -> Option<HighlightSet> {
        let id = self.window.selected()?;
        let mut sets = self.safe.library.highlight_sets().into_iter();
        sets.find(|set| set.id == id)
    }

    /// Shows the sets and selects this one, or the first one.
    fn refresh(&self, select: Option<Id>) {
        let library = &self.safe.library;
        let sets = library.highlight_sets();
        let state = included_state(&sets);
        let tree = library.tree();
        let items = sets.into_iter().map(|set| {
            let templates = library.templates_where(|template| template.uses_highlight(set.id));
            let servers = library.servers_where(|settings| settings.uses_highlight(set.id));
            let uses = tree.uses_of_highlight(set.id).len() + templates.len() + servers.len();
            let uses = match uses {
                0 => "not used".to_owned(),
                uses => format!("chosen in {}", words::count(uses, "place")),
            };
            let rules = words::count(set.rules.len(), "rule");
            Item {
                id: set.id,
                title: set.name,
                lines: vec![format!("{rules}, {uses}")],
            }
        });
        self.window.show(items.collect(), select);

        // Only for a changed set, there is a question first.
        self.restore.set_label(match state {
            Included::Changed => "Restore…",
            _ => "Restore",
        });
        self.restore.set_sensitive(state != Included::Unchanged);
        self.included.set_subtitle(match state {
            Included::Unchanged => "It is there and was not changed.",
            Included::Changed => "It is not the same as in this version of Ropewalk.",
            Included::Missing => "Adds it again. Your own sets stay as they are.",
        });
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

    fn refresh_and_focus(&self, select: Option<Id>) {
        self.refresh(select);
        self.window.grab_focus();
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
                let answer = manager.safe.ask(editor.window.clone(), true).await;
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

const WIDTH: i32 = 640;
const HEIGHT: i32 = 680;

struct Editor {
    window: Rc<ConfigWindow>,
    id: Id,
    /// Their names are taken.
    others: Vec<HighlightSet>,
    look: &'static Terminal,
    name: adw::EntryRow,
    rules: RefCell<Vec<Rule>>,
    list: gtk::ListBox,
    add: gtk::Button,
    remove: gtk::Button,
    up: gtk::Button,
    down: gtk::Button,
    /// The fields of the selected rule.
    fields: RefCell<Option<gtk::Widget>>,
    pattern: adw::EntryRow,
    regex: adw::SwitchRow,
    whole_word: adw::SwitchRow,
    match_case: adw::SwitchRow,
    bold: adw::SwitchRow,
    text: gtk::DropDown,
    background: gtk::DropDown,
    sample: gtk::TextView,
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
        let window = ConfigWindow::new(heading);
        window.set_size(WIDTH, HEIGHT);
        let scheme = safe.library.default_scheme();
        let switch = |title: &str, explanation: &str| switch_row(title, explanation, false);
        let editor = Rc::new(Self {
            window,
            id: set.id,
            others,
            look: style::terminal(scheme),
            name: entry_row("Name", &set.name),
            rules: RefCell::new(set.rules),
            list: gtk::ListBox::builder()
                .css_classes(["rules", "sample"])
                .build(),
            add: icon_button("list-add-symbolic", "Add a rule"),
            remove: icon_button("list-remove-symbolic", "Remove the rule"),
            up: icon_button("go-up-symbolic", "Move the rule up"),
            down: icon_button("go-down-symbolic", "Move the rule down"),
            fields: RefCell::default(),
            pattern: entry_row("Text to look for", ""),
            regex: switch(
                "Regular expression",
                "The text is a pattern, for example “err(or)?”.",
            ),
            whole_word: switch("Whole word", ""),
            match_case: switch("Match case", ""),
            bold: switch("Bold", ""),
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
        editor.window.set_focus(first);
        editor
    }

    fn arrange(&self) {
        let label = |widget: &gtk::Widget, text: &str| {
            widget.update_property(&[gtk::accessible::Property::Label(text)]);
        };
        label(self.list.upcast_ref(), "Rules");
        label(self.sample.upcast_ref(), "Sample text");
        self.sample.buffer().set_text(SAMPLE);
        if let Some(text) = self.pattern.delegate() {
            text.add_css_class("monospace");
        }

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

        middle.add_css_class("in-row");
        let text = choice_row("Text color", "", &self.text);
        let background = choice_row("Background color", "", &self.background);
        let fields = group(
            "Selected rule",
            &[
                self.pattern.upcast_ref(),
                text.upcast_ref(),
                background.upcast_ref(),
                self.bold.upcast_ref(),
                self.whole_word.upcast_ref(),
                self.match_case.upcast_ref(),
                self.regex.upcast_ref(),
            ],
        );
        self.fields.replace(Some(fields.clone()));
        self.window.add(
            "General",
            "text-x-generic-symbolic",
            &[
                group("", &[self.name.upcast_ref()]),
                explained_group(
                    "Rules",
                    "Where several rules match the same text, the first one wins.",
                    &[wide_row(&middle).upcast_ref()],
                ),
                fields,
            ],
        );

        let sample = gtk::ScrolledWindow::builder()
            .child(&self.sample)
            .min_content_height(92)
            .max_content_height(92)
            .hexpand(true)
            .has_frame(true)
            .build();
        // Stays visible while a rule is changed.
        let below = gtk::Box::new(gtk::Orientation::Vertical, 4);
        below.append(&note("Sample text, which you can change:"));
        below.append(&sample);
        self.window.set_footer(&below);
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
            check.connect_active_notify(move |_| changed());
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
            help::show_if_cut(&label);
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
        if let Some(fields) = &*self.fields.borrow() {
            fields.set_sensitive(rule.is_some());
        }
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

    /// Shows the rules in their colors, the sample, and what is wrong.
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
        let is_bad_name = matches!(result, Err(SetError::BadName | SetError::SameName));
        show_error(&self.name, is_bad_name);
        let saving = match result {
            Ok(()) => Saving::Ready,
            // Not a mistake, only not filled in yet.
            Err(SetError::NoName) => Saving::Later("Enter a name first"),
            Err(SetError::Rule {
                error: RuleError::Empty,
                ..
            }) => Saving::Later("Enter the text of each rule first"),
            Err(error) => Saving::Wrong(Problem {
                text: error.to_string(),
                category: 0,
                widget: self.name.clone().upcast(),
            }),
        };
        self.window.set_saving(saving);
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
