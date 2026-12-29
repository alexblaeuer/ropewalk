//! The dialogs for connection templates.

use std::cell::RefCell;
use std::rc::{Rc, Weak};

use adw::prelude::*;
use gtk::{glib, pango};
use ropewalk_core::template::{Template, TemplateError, check_all};
use ropewalk_core::tree::{Id, TreeError};

use crate::config_window::{ConfigWindow, Problem, Saving, entry_row, group};
use crate::dialogs::{self, CANCEL, CONTINUE};
use crate::edit_dialog::{note, notes_group, port, port_row, show_error, text_of, text_view};
use crate::safe::Safe;
use crate::settings_fields::{Above, Purpose, SettingsFields};
use crate::words;

pub const UNUSABLE: &str = "The templates cannot be used";
pub const NOT_SAVED: &str = "The templates were not saved";

/// Says so if there is a problem with the file. It may have been repaired in
/// the meantime.
async fn is_usable(safe: &Rc<Safe>) -> bool {
    if safe.library.template_problem().is_some() {
        safe.library.load_templates().await;
    }
    let Some(problem) = safe.library.template_problem() else {
        return true;
    };
    safe.ask(dialogs::problem(UNUSABLE, &problem), false).await;
    false
}

/// Shows all templates.
pub fn show(safe: &Rc<Safe>) {
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        if is_usable(&safe).await {
            manage(&safe).await;
        }
    });
}

/// Offers to save a new template that was made from a connection. `remark` is
/// shown at the top.
pub fn save_as(safe: &Rc<Safe>, template: Template, remark: Option<&'static str>) {
    let safe = safe.clone();
    glib::spawn_future_local(async move {
        if is_usable(&safe).await {
            let name = edit(&safe, "Save as template", remark, template, false).await;
            if let Some((_, name)) = name {
                safe.say(&format!(
                    "Saved the template “{name}”. “New connection” offers it."
                ));
            }
        }
    });
}

/// Edits a template and saves it, as a new one if its ID is new. Returns its
/// ID and name. `over` is for use from inside another dialog.
async fn edit(
    safe: &Rc<Safe>,
    heading: &str,
    remark: Option<&str>,
    mut template: Template,
    over: bool,
) -> Option<(Id, String)> {
    loop {
        let editor = Editor::new(heading, remark, template, safe);
        if safe.ask(editor.window.clone(), over).await != CONTINUE {
            return None;
        }
        let (all, changed) = editor.read().ok()?;
        let Err(error) = safe.library.save_templates(all).await else {
            return Some((changed.id, changed.name));
        };
        safe.ask(dialogs::problem(NOT_SAVED, &error.to_string()), over)
            .await;
        if safe.library.template_problem().is_some() {
            return None;
        }
        // Once more, so that the changes are not lost.
        template = changed;
    }
}

// List

struct Manager {
    safe: Rc<Safe>,
    list: gtk::ListBox,
    ids: RefCell<Vec<Id>>,
    new: gtk::Button,
    edit: gtk::Button,
    duplicate: gtk::Button,
    delete: gtk::Button,
}

async fn manage(safe: &Rc<Safe>) {
    let dialog = adw::AlertDialog::new(
        Some("Templates"),
        Some(
            "A new connection can start with the values of a template. They are copied, so changes \
             here do not affect existing connections.",
        ),
    );
    dialog.add_responses(&[(CANCEL, "Close")]);
    dialog.set_close_response(CANCEL);
    let manager = Rc::new(Manager {
        safe: safe.clone(),
        list: gtk::ListBox::builder().css_classes(["credentials"]).build(),
        ids: RefCell::default(),
        new: gtk::Button::with_label("New…"),
        edit: gtk::Button::with_label("Edit…"),
        duplicate: gtk::Button::with_label("Duplicate…"),
        delete: gtk::Button::with_label("Delete…"),
    });
    manager
        .list
        .update_property(&[gtk::accessible::Property::Label("Templates")]);
    let empty = note("No templates yet.");
    empty.set_margin_top(24);
    empty.set_margin_bottom(24);
    empty.set_xalign(0.5);
    manager.list.set_placeholder(Some(&empty));
    let list = gtk::ScrolledWindow::builder()
        .child(&manager.list)
        .min_content_height(180)
        .max_content_height(180)
        .has_frame(true)
        .build();
    let buttons = gtk::Box::builder().spacing(6).build();
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .width_request(420)
        .build();
    content.append(&list);
    content.append(&buttons);
    dialog.set_extra_child(Some(&content));

    let connect = |button: &gtk::Button, run: fn(&Rc<Manager>)| {
        buttons.append(button);
        let weak = Rc::downgrade(&manager);
        button.connect_clicked(move |_| {
            if let Some(manager) = weak.upgrade() {
                run(&manager);
            }
        });
    };
    connect(&manager.new, |manager| {
        manager.open("New template", Template::empty());
    });
    connect(&manager.edit, Manager::edit_selected);
    connect(&manager.duplicate, |manager| {
        if let Some(mut template) = manager.selected() {
            template.id = Id::new_v4();
            template.name = format!("{} (copy)", template.name);
            manager.open("Duplicate template", template);
        }
    });
    connect(&manager.delete, |manager| {
        let manager = manager.clone();
        glib::spawn_future_local(async move { manager.delete_selected().await });
    });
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
    let row = manager.list.selected_row().and_upcast::<gtk::Widget>();
    dialog.set_focus(Some(row.as_ref().unwrap_or(manager.new.upcast_ref())));
    // Keeps the manager until the dialog is closed.
    safe.ask(dialog, false).await;
}

impl Manager {
    fn selected(&self) -> Option<Template> {
        let row = self.list.selected_row()?;
        let id = self.ids.borrow().get(row.index() as usize).copied()?;
        let mut templates = self.safe.library.templates().into_iter();
        templates.find(|template| template.id == id)
    }

    fn enable(&self) {
        let selected = self.list.selected_row().is_some();
        for button in [&self.edit, &self.duplicate, &self.delete] {
            button.set_sensitive(selected);
        }
    }

    /// Shows the templates and selects this one, or the first one.
    fn refresh(&self, select: Option<Id>) {
        // Not `remove_all`, which also removes the text for an empty list.
        while let Some(row) = self.list.row_at_index(0) {
            self.list.remove(&row);
        }
        let library = &self.safe.library;
        let templates = library.templates();
        self.ids.replace(templates.iter().map(|t| t.id).collect());
        for template in &templates {
            let row = gtk::Box::builder()
                .orientation(gtk::Orientation::Vertical)
                .build();
            let login = match &template.settings.login {
                Some(login) => words::login(login, &self.safe.vault),
                None => "from folder".into(),
            };
            for (text, class) in [
                (template.name.clone(), "title"),
                (
                    format!("Port {}, login: {login}", template.port),
                    "secondary",
                ),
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
        let at = templates.iter().position(|t| Some(t.id) == select);
        let row = self.list.row_at_index(at.unwrap_or(0) as i32);
        self.list.select_row(row.as_ref());
        self.enable();
    }

    /// The row and the button that had the keyboard may be gone. Without a
    /// focus, Escape would not close the dialog.
    fn refresh_and_focus(&self, select: Option<Id>) {
        self.refresh(select);
        match self.list.selected_row() {
            Some(row) => row.grab_focus(),
            None => self.new.grab_focus(),
        };
    }

    fn edit_selected(self: &Rc<Self>) {
        if let Some(template) = self.selected() {
            self.open("Edit template", template);
        }
    }

    fn open(self: &Rc<Self>, heading: &'static str, template: Template) {
        let manager = self.clone();
        glib::spawn_future_local(async move {
            let before = manager.selected().map(|template| template.id);
            let saved = edit(&manager.safe, heading, None, template, true).await;
            manager.refresh_and_focus(saved.map(|(id, _)| id).or(before));
        });
    }

    async fn delete_selected(&self) {
        let Some(template) = self.selected() else {
            return;
        };
        let heading = format!("Delete the template “{}”?", template.name);
        let body = "Connections that were made from it stay as they are. You cannot undo this.";
        let dialog = dialogs::delete(&heading, body, || {});
        dialog.set_default_response(Some(CANCEL));
        if self.safe.ask(dialog, true).await != CONTINUE {
            return;
        }
        let library = &self.safe.library;
        let mut templates = library.templates();
        templates.retain(|other| other.id != template.id);
        match library.save_templates(templates).await {
            Ok(()) => self.safe.say("Deleted the template."),
            Err(error) => {
                let dialog = dialogs::problem(NOT_SAVED, &error.to_string());
                self.safe.ask(dialog, true).await;
            }
        }
        self.refresh_and_focus(None);
    }
}

// One template

struct Editor {
    window: Rc<ConfigWindow>,
    id: Id,
    safe: Rc<Safe>,
    name: adw::EntryRow,
    port: adw::SpinRow,
    settings: Rc<SettingsFields>,
    notes: gtk::TextView,
}

impl Editor {
    fn new(heading: &str, remark: Option<&str>, template: Template, safe: &Rc<Safe>) -> Rc<Self> {
        let tree = safe.library.tree();
        let editor = Rc::new_cyclic(|weak: &Weak<Self>| Self {
            window: ConfigWindow::new(heading),
            id: template.id,
            safe: safe.clone(),
            name: entry_row("Template name", &template.name),
            port: port_row(template.port),
            settings: SettingsFields::new(&tree, safe, Purpose::Template, &template.settings, {
                let weak = weak.clone();
                move || {
                    if let Some(editor) = weak.upgrade() {
                        editor.refresh();
                    }
                }
            }),
            notes: text_view(&template.notes),
        });
        let mut page: Vec<gtk::Widget> = Vec::new();
        if let Some(remark) = remark {
            page.push(note(remark).upcast());
        }
        page.push(group(
            "",
            &[editor.name.upcast_ref(), editor.port.upcast_ref()],
        ));
        page.push(notes_group(&editor.notes));
        let hint = "“From folder” means the folder of the new connection. Its name and host are \
                    entered when it is created.";
        page.push(note(hint).upcast());
        editor.window.add("General", "go-home-symbolic", &page);
        editor.settings.add_to(&editor.window);
        let weak = Rc::downgrade(&editor);
        editor.name.connect_changed(move |_| {
            if let Some(editor) = weak.upgrade() {
                editor.refresh();
            }
        });
        editor.refresh();
        editor.window.set_focus(&editor.name);
        editor
    }

    /// All templates as they are afterward, and this one.
    fn read(&self) -> Result<(Vec<Template>, Template), TemplateError> {
        let template = Template {
            id: self.id,
            name: self.name.text().trim().to_owned(),
            port: port(&self.port),
            notes: text_of(&self.notes),
            settings: self.settings.read()?,
        };
        let mut all = self.safe.library.templates();
        match all.iter_mut().find(|other| other.id == self.id) {
            Some(old) => *old = template.clone(),
            None => all.push(template.clone()),
        }
        check_all(&all)?;
        Ok((all, template))
    }

    fn refresh(&self) {
        self.settings.refresh(Above::Unknown);
        self.settings.count_in(&self.window);
        let result = self.read();
        show_error(&self.name, matches!(result, Err(TemplateError::SameName)));
        self.window.set_saving(match result {
            Ok(_) => Saving::Ready,
            // Not a mistake, only not filled in yet.
            Err(TemplateError::Content(TreeError::NoName)) => Saving::Later("Enter a name first"),
            Err(error) => Saving::Wrong(self.problem(&error)),
        });
    }

    fn problem(&self, error: &TemplateError) -> Problem {
        let in_settings = match error {
            TemplateError::Content(error) => self.settings.problem(error),
            TemplateError::SameName | TemplateError::SameId => None,
        };
        in_settings.unwrap_or_else(|| Problem {
            text: error.to_string(),
            category: 0,
            widget: match error {
                TemplateError::Content(TreeError::LongNotes) => self.notes.clone().upcast(),
                _ => self.name.clone().upcast(),
            },
        })
    }
}
