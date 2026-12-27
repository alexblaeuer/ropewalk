//! Templates for new connections.

use std::collections::HashSet;

use serde::{Deserialize, Serialize};
use thiserror::Error;

use crate::address::{AddressError, DEFAULT_PORT};
use crate::settings::{Highlight, Login, Settings};
use crate::tree::{Id, Item, Kind, TreeError, check_name, check_notes};

/// What a new connection can start with. The values are copied, so later
/// changes do not affect the connections made from it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub id: Id,
    /// Of the template itself, not of the connections.
    pub name: String,
    #[serde(default = "default_port")]
    pub port: u16,
    #[serde(default, skip_serializing_if = "String::is_empty")]
    pub notes: String,
    #[serde(default, skip_serializing_if = "Settings::is_empty")]
    pub settings: Settings,
}

fn default_port() -> u16 {
    DEFAULT_PORT
}

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum TemplateError {
    #[error("{0}")]
    Content(#[from] TreeError),
    #[error("There is already a template with this name.")]
    SameName,
    #[error("Two templates have the same ID.")]
    SameId,
}

impl Template {
    /// A template without any settings.
    pub fn empty() -> Self {
        Self {
            id: Id::new_v4(),
            name: String::new(),
            port: DEFAULT_PORT,
            notes: String::new(),
            settings: Settings::default(),
        }
    }

    /// Everything but the host and the folder. What the connection inherits
    /// stays "from folder", and so does a login that belongs to the connection
    /// only. `None` for a folder.
    pub fn from_connection(item: &Item) -> Option<Self> {
        let Kind::Connection { port, notes, .. } = &item.kind else {
            return None;
        };
        let mut settings = item.settings.clone();
        settings
            .login
            .take_if(|login| matches!(login, Login::Own { .. }));
        Some(Self {
            id: Id::new_v4(),
            name: item.name.clone(),
            port: *port,
            notes: notes.clone(),
            settings,
        })
    }

    pub fn check(&self) -> Result<(), TreeError> {
        check_name(&self.name)?;
        self.settings.check()?;
        if matches!(self.settings.login, Some(Login::Own { .. })) {
            return Err(TreeError::OwnLoginInTemplate);
        }
        if self.port == 0 {
            return Err(AddressError::BadPort.into());
        }
        check_notes(&self.notes)
    }

    pub fn uses_credential(&self, id: Id) -> bool {
        self.settings.uses_credential(id)
    }

    pub fn uses_highlight(&self, id: Id) -> bool {
        self.settings.uses_highlight(id)
    }

    pub fn uses_as_jump(&self, ids: &[Id]) -> bool {
        self.settings.uses_as_jump(ids)
    }

    /// Asks for the login instead of using this credential.
    pub fn forget_credential(&mut self, id: Id) {
        if self.uses_credential(id) {
            self.settings.login = Some(Login::default());
        }
    }

    pub fn forget_highlight(&mut self, id: Id) {
        if self.uses_highlight(id) {
            self.settings.highlight = Some(Highlight::None);
        }
    }
}

/// Checks each template, and that they can be told apart.
pub fn check_all(templates: &[Template]) -> Result<(), TemplateError> {
    let (mut ids, mut names) = (HashSet::new(), HashSet::new());
    for template in templates {
        template.check()?;
        if !ids.insert(template.id) {
            return Err(TemplateError::SameId);
        }
        if !names.insert(template.name.trim().to_lowercase()) {
            return Err(TemplateError::SameName);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::settings::Jump;
    use crate::settings::Logging;
    use crate::tree::tests::{connection, folder};

    #[test]
    fn has_no_login_of_its_own() {
        let mut item = connection("web", None);
        let login = Login::Own { id: Id::new_v4() };
        item.settings.login = Some(login.clone());
        item.settings.logging = Some(Logging::Raw);
        let mut template = Template::from_connection(&item).unwrap();
        assert_eq!(template.settings.login, None);
        assert_eq!(template.settings.logging, Some(Logging::Raw));
        assert_eq!(template.check(), Ok(()));
        template.settings.login = Some(login);
        assert_eq!(template.check(), Err(TreeError::OwnLoginInTemplate));
        // Others stay.
        item.settings.login = Some(Login::Credential { id: Id::new_v4() });
        let template = Template::from_connection(&item).unwrap();
        assert_eq!(template.settings, item.settings);
    }

    fn named(name: &str) -> Template {
        Template {
            name: name.into(),
            ..Template::empty()
        }
    }

    #[test]
    fn a_connection_becomes_a_template() {
        let mut item = connection("web", None);
        item.settings.logging = Some(Logging::Raw);
        item.kind = Kind::Connection {
            host: "web.example.net".into(),
            port: 2222,
            notes: "Rack 4".into(),
            origin: None,
        };
        let template = Template::from_connection(&item).unwrap();
        assert_eq!(template.name, "web");
        assert_eq!((template.port, &*template.notes), (2222, "Rack 4"));
        // What is inherited stays inherited.
        assert_eq!(template.settings, item.settings);
        assert_eq!(template.settings.login, None);
        assert_eq!(Template::from_connection(&folder("a", None)), None);
    }

    #[test]
    fn wrong_templates_are_refused() {
        let mut same_id = named("b");
        let a = named("a");
        same_id.id = a.id;
        assert_eq!(check_all(&[a.clone(), named("b")]), Ok(()));
        assert_eq!(check_all(&[a.clone(), same_id]), Err(TemplateError::SameId));
        assert_eq!(
            check_all(&[a.clone(), named(" A")]),
            Err(TemplateError::SameName)
        );
        assert_eq!(named(" ").check(), Err(TreeError::NoName));
        let no_port = Template { port: 0, ..a };
        assert!(no_port.check().is_err());
    }

    #[test]
    fn forgets_only_what_is_deleted() {
        let (gone, other) = (Id::new_v4(), Id::new_v4());
        let mut template = named("a");
        template.settings.login = Some(Login::Credential { id: gone });
        template.settings.highlight = Some(Highlight::Set(gone));
        template.settings.jump = Some(Jump::Via(gone));
        let before = template.clone();
        template.forget_credential(other);
        template.forget_highlight(other);
        assert_eq!(template, before);
        assert!(!template.uses_as_jump(&[other]));
        assert!(template.uses_as_jump(&[other, gone]));
        template.forget_credential(gone);
        template.forget_highlight(gone);
        assert_eq!(template.settings.login, Some(Login::default()));
        assert_eq!(template.settings.highlight, Some(Highlight::None));
    }
}
