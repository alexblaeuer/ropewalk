//! Fields to choose a credential from the vault or a key from the SSH agent, and
//! to enter a login for one entry.

use std::cell::{Cell, RefCell};
use std::rc::Rc;
use std::sync::Arc;

use adw::prelude::*;
use gtk::glib;
use ropewalk_core::settings::Login;
use ropewalk_core::tree::Id;
use ropewalk_core::vault::{Credential, Status};

use crate::config_window::{choice_row, control_row, show_as_value};
use crate::edit_dialog::{drop_down, note};
use crate::library::agent_socket;
use crate::safe::Safe;
use crate::{credentials, words};

type Changed = Box<dyn Fn()>;

/// A list, or the state of the vault, and a button.
pub struct CredentialPicker {
    pub root: gtk::Box,
    safe: Rc<Safe>,
    list: gtk::DropDown,
    /// What the list contains.
    ids: RefCell<Vec<Id>>,
    chosen: Cell<Option<Id>>,
    /// Why there is no list.
    empty: gtk::Label,
    /// "New…" or "Unlock…"
    button: gtk::Button,
    changed: Changed,
}

impl CredentialPicker {
    pub fn new(safe: &Rc<Safe>, chosen: Option<Id>, changed: impl Fn() + 'static) -> Rc<Self> {
        let picker = Rc::new(Self {
            root: gtk::Box::builder().spacing(6).build(),
            safe: safe.clone(),
            list: drop_down(&[]),
            ids: RefCell::default(),
            chosen: Cell::new(chosen),
            empty: note(""),
            button: gtk::Button::new(),
            changed: Box::new(changed),
        });
        picker.list.set_hexpand(true);
        picker.empty.set_hexpand(true);
        picker.root.append(&picker.list);
        picker.root.append(&picker.empty);
        picker.root.append(&picker.button);
        picker.show();

        let weak = Rc::downgrade(&picker);
        picker.list.connect_selected_notify(move |list| {
            let Some(picker) = weak.upgrade() else { return };
            // Not possible while the list is being filled.
            let id = match picker.ids.try_borrow() {
                Ok(ids) => ids.get(list.selected() as usize).copied(),
                Err(_) => None,
            };
            if id.is_some() {
                picker.chosen.set(id);
                (picker.changed)();
            }
        });
        let weak = Rc::downgrade(&picker);
        picker.button.connect_clicked(move |_| {
            if let Some(picker) = weak.upgrade() {
                picker.new_or_unlock();
            }
        });
        let weak = Rc::downgrade(&picker);
        safe.on_change(move || {
            let picker = weak.upgrade();
            if let Some(picker) = &picker {
                picker.show();
                (picker.changed)();
            }
            picker.is_some()
        });
        picker
    }

    /// The same as a row of a configuration window.
    pub fn row(&self) -> adw::ActionRow {
        show_as_value(&self.list);
        self.button.set_valign(gtk::Align::Center);
        let row = control_row("Credential", "", &self.root);
        row.set_activatable_widget(Some(&self.list));
        row
    }

    pub fn chosen(&self) -> Option<Id> {
        self.chosen.get()
    }

    pub fn choose(&self, id: Id) {
        self.chosen.set(Some(id));
        self.show();
    }

    /// Only while the vault is open.
    pub fn credential(&self) -> Option<Arc<Credential>> {
        self.safe.vault.get(self.chosen.get()?).ok()
    }

    /// Fills the list, or says why there is none.
    fn show(&self) {
        let list = self.safe.vault.list();
        let chosen = self.chosen.get();
        let mut texts = Vec::new();
        {
            let mut ids = self.ids.borrow_mut();
            ids.clear();
            for (id, credential) in list.iter().flatten() {
                ids.push(*id);
                texts.push(format!("{} ({})", credential.name, credential.user));
            }
            if let Some(chosen) = chosen
                && list.is_some()
                && !ids.contains(&chosen)
            {
                ids.insert(0, chosen);
                texts.insert(0, words::NO_CREDENTIAL.into());
            }
            let texts: Vec<_> = texts.iter().map(String::as_str).collect();
            self.list.set_model(Some(&gtk::StringList::new(&texts)));
            self.list.set_enable_search(texts.len() > 8);
            let at = ids.iter().position(|id| Some(*id) == chosen).unwrap_or(0);
            self.list.set_selected(at as u32);
            // The first one is selected if none was chosen yet.
            self.chosen.set(ids.get(at).copied().or(chosen));
        }
        self.list.set_visible(!texts.is_empty());
        self.empty.set_visible(texts.is_empty());
        let status = self.safe.vault.status();
        self.empty.set_label(match (status, chosen) {
            (Status::Locked, Some(_)) => words::LOCKED_CREDENTIAL,
            (Status::Locked, None) => "The vault is locked.",
            _ => "No credentials yet.",
        });
        self.button.set_label(if status == Status::Locked {
            "Unlock…"
        } else {
            "New…"
        });
    }

    fn new_or_unlock(self: &Rc<Self>) {
        let (weak, safe) = (Rc::downgrade(self), self.safe.clone());
        glib::spawn_future_local(async move {
            if safe.vault.status() == Status::Locked {
                safe.open(true).await;
                return;
            }
            let created = credentials::edit(&safe, None).await;
            if let (Some(id), Some(picker)) = (created, weak.upgrade()) {
                picker.chosen.set(Some(id));
                picker.show();
                (picker.changed)();
            }
        });
    }
}

/// A row with the login that belongs to one entry, in words, and a button to
/// enter it.
pub struct OwnLogin {
    pub root: adw::ActionRow,
    safe: Rc<Safe>,
    chosen: Cell<Option<Id>>,
    /// "Enter…", "Change…" or "Unlock…"
    button: gtk::Button,
    changed: Changed,
}

impl OwnLogin {
    pub fn new(safe: &Rc<Safe>, changed: impl Fn() + 'static) -> Rc<Self> {
        let button = gtk::Button::builder().valign(gtk::Align::Center).build();
        let own = Rc::new(Self {
            root: control_row("Own login", "", &button),
            safe: safe.clone(),
            chosen: Cell::default(),
            button,
            changed: Box::new(changed),
        });
        own.show();
        let weak = Rc::downgrade(&own);
        own.button.connect_clicked(move |_| {
            if let Some(own) = weak.upgrade() {
                own.enter_or_unlock();
            }
        });
        let weak = Rc::downgrade(&own);
        safe.on_change(move || {
            let own = weak.upgrade();
            if let Some(own) = &own {
                own.show();
            }
            own.is_some()
        });
        own
    }

    pub fn chosen(&self) -> Option<Id> {
        self.chosen.get()
    }

    pub fn choose(&self, id: Id) {
        self.chosen.set(Some(id));
        self.show();
    }

    fn is_locked(&self) -> bool {
        self.chosen.get().is_some() && self.safe.vault.status() == Status::Locked
    }

    fn show(&self) {
        let text = match self.chosen.get() {
            Some(id) => words::login(&Login::Own { id }, &self.safe.vault),
            None => "Not entered yet.".into(),
        };
        self.root.set_subtitle(&text);
        self.button.set_label(match self.chosen.get() {
            _ if self.is_locked() => "Unlock…",
            Some(_) => "Change…",
            None => "Enter…",
        });
    }

    fn enter_or_unlock(self: &Rc<Self>) {
        let (weak, safe) = (Rc::downgrade(self), self.safe.clone());
        let (is_locked, id) = (self.is_locked(), self.chosen.get());
        glib::spawn_future_local(async move {
            if is_locked {
                safe.open(true).await;
                return;
            }
            let entered = credentials::edit_own(&safe, id).await;
            if let (Some(id), Some(own)) = (entered, weak.upgrade()) {
                own.choose(id);
                (own.changed)();
            }
        });
    }
}

/// A row with a list of the keys in the SSH agent.
pub struct AgentPicker {
    /// It also says why there are no keys.
    pub root: adw::ActionRow,
    list: gtk::DropDown,
    /// What the list contains. The first entry stands for any key.
    keys: RefCell<Vec<Option<String>>>,
    asked: Cell<bool>,
}

impl AgentPicker {
    pub fn new(chosen: Option<String>) -> Rc<Self> {
        let list = drop_down(&[]);
        let picker = Rc::new(Self {
            root: choice_row("Key", "", &list),
            list,
            keys: RefCell::default(),
            asked: Cell::default(),
        });
        picker.show(chosen, &[]);
        picker
    }

    /// The fingerprint. `None` for any key.
    pub fn chosen(&self) -> Option<String> {
        let at = self.list.selected() as usize;
        self.keys.borrow().get(at).cloned().flatten()
    }

    /// A key that is not in the list is added.
    pub fn choose(&self, key: Option<String>) {
        let at = self.keys.borrow().iter().position(|other| *other == key);
        let at = at.unwrap_or_else(|| {
            if let Some(texts) = self.list.model().and_downcast::<gtk::StringList>() {
                texts.append(&absent_key(key.as_deref()));
            }
            let mut keys = self.keys.borrow_mut();
            keys.push(key);
            keys.len() - 1
        });
        self.list.set_selected(at as u32);
    }

    fn show(&self, chosen: Option<String>, found: &[(String, String)]) {
        let mut keys = vec![None];
        let mut texts = vec!["Any key (tries up to 5)".to_owned()];
        for (fingerprint, comment) in found {
            keys.push(Some(fingerprint.clone()));
            // The end of a long comment says less than the start of the hash.
            let short: String = fingerprint.chars().take(17).collect();
            texts.push(format!("{comment} ({short}…)"));
        }
        if chosen.is_some() && !keys.contains(&chosen) {
            texts.push(absent_key(chosen.as_deref()));
            keys.push(chosen.clone());
        }
        let at = keys.iter().position(|key| *key == chosen).unwrap_or(0);
        self.keys.replace(keys);
        let texts: Vec<_> = texts.iter().map(String::as_str).collect();
        self.list.set_model(Some(&gtk::StringList::new(&texts)));
        self.list.set_selected(at as u32);
    }

    /// Asks the agent for its keys, the first time only.
    pub fn load(self: &Rc<Self>, safe: &Rc<Safe>) {
        if self.asked.replace(true) {
            return;
        }
        let (weak, sessions) = (Rc::downgrade(self), safe.library.sessions.clone());
        glib::spawn_future_local(async move {
            let result = sessions.agent_keys(agent_socket()).await;
            let Some(picker) = weak.upgrade() else { return };
            let problem = match result {
                Ok(keys) => {
                    let keys: Vec<_> = keys
                        .into_iter()
                        .map(|key| (key.fingerprint, key.comment))
                        .collect();
                    picker.show(picker.chosen(), &keys);
                    keys.is_empty()
                        .then(|| "The SSH agent has no keys at the moment.".to_owned())
                }
                Err(error) => Some(error.to_string()),
            };
            picker.root.set_subtitle(&problem.unwrap_or_default());
        });
    }
}

fn absent_key(fingerprint: Option<&str>) -> String {
    format!("{} (not in the agent now)", fingerprint.unwrap_or_default())
}
