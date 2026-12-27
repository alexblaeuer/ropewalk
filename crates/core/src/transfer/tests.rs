use std::collections::BTreeMap;
use std::fs;
use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;

use tokio::runtime::Handle;

use super::*;
use crate::algorithms::{Algorithms, Selection};
use crate::settings::{Commands, Highlight, Logging, Scheme};
use crate::storage::{Storage, Theme, WindowState};
use crate::tree::tests::{connection, folder, sample};
use crate::tree::{Item, Kind, TreeError};
use crate::vault::tests::CHEAP;
use crate::vault::{Credential, Secret, Status, Vault};

const MASTER: &str = "MARKER-master";
const PASSPHRASE: &str = "MARKER-passphrase";
const PASSWORD: &str = "MARKER-password";
const TOKEN: &str = "MARKER-token";

/// One computer with its files.
struct Computer {
    folder: tempfile::TempDir,
    storage: Storage,
    vault: Vault,
    transfer: Transfer,
}

impl Computer {
    fn new() -> Self {
        Self::at(tempfile::tempdir().unwrap())
    }

    fn at(folder: tempfile::TempDir) -> Self {
        let place = |name: &str| Some(folder.path().join(name));
        let storage = Storage::new(Handle::current(), place("config"), place("cache"));
        let vault = Vault::with_cost(Handle::current(), place("data"), CHEAP);
        Self {
            transfer: Transfer::with_cost(storage.clone(), vault.clone(), CHEAP),
            folder,
            storage,
            vault,
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    /// Reads all files, as the window does.
    async fn current(&self) -> Current {
        let sets = self.storage.load_highlights().await.unwrap();
        Current {
            package: Package {
                tree: Some(self.storage.load_tree().await.unwrap()),
                templates: Some(self.storage.load_templates().await.unwrap()),
                sets: Some(sets.into_iter().map(|ready| ready.set).collect()),
                servers: Some(self.storage.load_servers().await.unwrap()),
                settings: Some(self.storage.load_app_settings().await.unwrap()),
            },
            secrets: self.transfer.secrets(),
        }
    }

    async fn import(&self, contents: Contents, decisions: &Decisions) -> Merged {
        let current = self.current().await;
        let plan = Plan::new(contents, &current);
        let merged = plan.merge(decisions, &current).unwrap();
        self.transfer.import(merged.clone()).await.unwrap();
        merged
    }

    fn file(&self, name: &str) -> Option<Vec<u8>> {
        fs::read(self.path(name)).ok()
    }

    fn all_files(&self) -> Vec<Option<Vec<u8>>> {
        [
            "config/connections.toml",
            "config/templates.toml",
            "config/highlights.toml",
            "config/inventories.toml",
            "config/settings.toml",
            "data/vault.bin",
        ]
        .map(|name| self.file(name))
        .into()
    }
}

fn credential(name: &str, password: &str) -> Credential {
    Credential {
        name: name.into(),
        user: "deploy".into(),
        secret: Secret::Password(password.into()),
        is_own: false,
    }
}

/// Every kind of entry, with references between them.
fn full() -> (Contents, BTreeMap<&'static str, Id>) {
    let (mut tree, ids) = sample();
    let new = || Id::new_v4();
    let (login, key, template, set, server) = (new(), new(), new(), new(), new());
    let mut a = tree.get(ids["a"]).unwrap().clone();
    a.settings.login = Some(Login::Credential { id: login });
    a.settings.highlight = Some(Highlight::Set(set));
    tree.edit(ids["a"], a).unwrap();
    let mut x = tree.get(ids["x-a"]).unwrap().clone();
    x.settings.jump = Some(Jump::Via(ids["top"]));
    x.settings.commands = Some(vec!["cd /srv".to_owned()].into());
    x.settings.algorithms = Some(Algorithms::Own(Selection::new(|_| true)));
    if let Kind::Connection { origin, .. } = &mut x.kind {
        *origin = Some(inventory::ObjectRef {
            server,
            kind: "device".into(),
            id: "7".into(),
        });
    }
    tree.edit(ids["x-a"], x).unwrap();
    let mut inventory = Server {
        id: server,
        name: "Headquarters".into(),
        address: "https://n.example".into(),
        ..Server::empty("netbox")
    };
    let group = Settings {
        commands: Some(vec!["uptime".to_owned()].into()),
        ..Settings::default()
    };
    inventory.set_group("site", "3", "Zurich", group);
    let device = Settings {
        login: Some(Login::Credential { id: login }),
        commands: Some(vec!["show clock".to_owned()].into()),
        ..Settings::default()
    };
    inventory.set_device("device", "7", "sw-07", device);
    let package = Package {
        tree: Some(tree),
        templates: Some(vec![Template {
            id: template,
            name: "Switch".into(),
            port: 2222,
            settings: Settings {
                login: Some(Login::Credential { id: key }),
                ..Settings::default()
            },
            ..Template::empty()
        }]),
        sets: Some(vec![HighlightSet {
            id: set,
            name: "Mine".into(),
            ..HighlightSet::cisco_ios_xe()
        }]),
        servers: Some(vec![inventory]),
        settings: Some(AppSettings::default()),
    };
    let key_file = Credential {
        name: "Key".into(),
        user: "deploy".into(),
        secret: Secret::KeyFile {
            path: "/nowhere/id_ed25519".into(),
            passphrase: Some("MARKER-key".into()),
        },
        is_own: false,
    };
    let secrets = Secrets {
        credentials: [
            (login, Arc::new(credential("Shared", PASSWORD))),
            (key, Arc::new(key_file)),
        ]
        .into(),
        tokens: [(server, TOKEN.into())].into(),
    };
    let mut all: BTreeMap<_, _> = [
        ("login", login),
        ("key", key),
        ("template", template),
        ("set", set),
        ("server", server),
    ]
    .into();
    for name in ["a", "x-a", "b", "top"] {
        all.insert(name, ids[name]);
    }
    (Contents { package, secrets }, all)
}

fn only_tree(tree: Tree) -> Contents {
    Contents {
        package: Package {
            tree: Some(tree),
            ..Package::default()
        },
        secrets: Secrets::default(),
    }
}

fn contains(bytes: &[u8], text: &str) -> bool {
    bytes
        .windows(text.len())
        .any(|part| part == text.as_bytes())
}

fn password_of(secrets: &Secrets, id: Id) -> String {
    match &secrets.credentials[&id].secret {
        Secret::Password(password) => password.expose_secret().to_owned(),
        Secret::KeyFile { path, .. } => path.clone(),
    }
}

fn with_host(tree: &Tree, id: Id, new: &str) -> Tree {
    let mut tree = tree.clone();
    let mut item = tree.get(id).unwrap().clone();
    if let Kind::Connection { host, .. } = &mut item.kind {
        *host = new.into();
    }
    tree.edit(id, item).unwrap();
    tree
}

fn host_of(tree: &Tree, id: Id) -> &str {
    match &tree.get(id).unwrap().kind {
        Kind::Connection { host, .. } => host,
        Kind::Folder => panic!("a folder"),
    }
}

fn all(choice: Choice) -> Decisions {
    Decisions {
        all: choice,
        ..Decisions::default()
    }
}

#[tokio::test]
async fn an_encrypted_export_works_on_another_computer() {
    let (first, second) = (Computer::new(), Computer::new());
    let (contents, ids) = full();
    let path = first.path("export.ropewalk");
    // Only the user can read it, also if there was a file before.
    fs::write(&path, "old").unwrap();
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    first
        .transfer
        .export_encrypted(contents.clone(), PASSPHRASE.into(), path.clone())
        .await
        .unwrap();
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let bytes = fs::read(&path).unwrap();
    // Long enough not to appear in random bytes by chance.
    for text in [
        "MARKER",
        "deploy",
        "Shared",
        "example",
        "cd /srv",
        "Headquarters",
    ] {
        assert!(!contains(&bytes, text), "{text}");
    }

    let received = second.transfer.receive(path).await.unwrap();
    assert!(received.is_encrypted());
    let wrong = second
        .transfer
        .open(received.clone(), Some("MARKER-wrong-one".into()))
        .await;
    assert_eq!(wrong.unwrap_err(), TransferError::NotOpened);
    let opened = second.transfer.open(received, Some(PASSPHRASE.into()));
    let opened = opened.await.unwrap();
    assert_eq!(opened.package, contents.package);
    assert!(
        second
            .transfer
            .needs_vault(&opened, &second.current().await)
    );
    second.vault.create("another master".into()).await.unwrap();
    let mut merged = second.import(opened, &Decisions::default()).await;
    assert_eq!(merged.commands.len(), 3);

    // Everything is there after a restart. Only the commands are off.
    let second = Computer::at(second.folder);
    second.vault.look().await.unwrap();
    second.vault.unlock("another master".into()).await.unwrap();
    let now = second.current().await;
    let places: Vec<_> = merged.commands.iter().map(|c| c.place.clone()).collect();
    assert_ne!(now.package.tree, contents.package.tree);
    merged.switch_on(&places);
    assert_eq!(merged.package.tree, contents.package.tree);
    assert_eq!(merged.package.servers, contents.package.servers);
    assert_eq!(now.package.templates, contents.package.templates);
    let sets = now.package.sets.unwrap();
    assert!(sets.iter().any(|set| set.id == ids["set"]));
    let secrets = now.secrets.unwrap();
    assert_eq!(password_of(&secrets, ids["login"]), PASSWORD);
    assert_eq!(
        second.vault.token(ids["server"]).unwrap().expose_secret(),
        TOKEN
    );
}

#[tokio::test]
async fn a_plain_export_never_contains_a_secret() {
    let first = Computer::new();
    let (contents, _) = full();
    let path = first.path("export.toml");
    // There is no way to hand over the secrets here.
    first
        .transfer
        .export_plain(contents.package.clone(), path.clone())
        .await
        .unwrap();
    let bytes = fs::read(&path).unwrap();
    for text in ["MARKER", "Shared", "deploy", "id_ed25519"] {
        assert!(!contains(&bytes, text), "{text}");
    }
    assert!(contains(&bytes, "top.example.net"));
    let mode = fs::metadata(&path).unwrap().permissions().mode();
    assert_eq!(mode & 0o777, 0o600);
    let received = first.transfer.receive(path).await.unwrap();
    assert!(!received.is_encrypted());
    let opened = first.transfer.open(received, None).await.unwrap();
    assert_eq!(opened.package, contents.package);
    assert!(opened.secrets.is_empty());
}

#[tokio::test]
async fn weak_passphrases_and_wrong_master_passwords_are_refused() {
    let computer = Computer::new();
    let (contents, ids) = full();
    let path = computer.path("export.ropewalk");
    computer.vault.create(MASTER.into()).await.unwrap();
    let id = computer
        .vault
        .save(None, credential("a", PASSWORD))
        .await
        .unwrap();
    computer.vault.lock();
    for (passphrase, error) in [
        ("elevenchars", TransferError::ShortPassphrase),
        (MASTER, TransferError::MasterPassword),
    ] {
        let export =
            computer
                .transfer
                .export_encrypted(contents.clone(), passphrase.into(), path.clone());
        assert_eq!(export.await, Err(error));
        assert!(!path.exists());
    }
    computer.vault.unlock(MASTER.into()).await.unwrap();
    let wanted = || [id, ids["login"]].into();
    let wrong = computer
        .vault
        .take_out(wanted(), BTreeSet::new(), "wrong master".into())
        .await;
    assert_eq!(wrong.unwrap_err(), VaultError::WrongPassword);
    let right = computer
        .vault
        .take_out(wanted(), BTreeSet::new(), MASTER.into())
        .await;
    assert_eq!(right.unwrap().credentials(), 1);
}

#[test]
fn damaged_and_newer_files_are_refused() {
    let (contents, _) = full();
    let passphrase = SecretString::from(PASSPHRASE);
    let sealed = seal(&contents, &passphrase, CHEAP).unwrap();
    let open = |bytes: &[u8]| {
        let received = Received(bytes.to_vec());
        received.open(Some(&passphrase)).map(drop)
    };
    assert_eq!(open(&sealed), Ok(()));
    for at in [40, 60, 80, sealed.len() - 1] {
        let mut bytes = sealed.clone();
        bytes[at] ^= 1;
        assert_eq!(open(&bytes), Err(TransferError::NotOpened), "{at}");
    }
    assert!(open(&sealed[..sealed.len() - 5]).is_err());
    let mut newer = sealed.clone();
    newer[16] = 9;
    assert_eq!(open(&newer), Err(TransferError::Newer(9)));

    let text = String::from_utf8(write_package(&contents.package).unwrap()).unwrap();
    let read = |text: &str| Received(text.into()).open(None).map(drop);
    assert_eq!(read(&text), Ok(()));
    let newer = text.replacen("version = 1", "version = 2\nmore = 1", 1);
    assert_eq!(read(&newer), Err(TransferError::Newer(2)));
    for damaged in [
        text.replacen("port = 2222", "port = 0", 1),
        text.replacen("port = 2222", "password = \"x\"", 1),
        text.replacen("\"connections\", ", "", 1),
        format!("{text}\n[[folder]]\nname = \"x\""),
    ] {
        assert!(matches!(read(&damaged), Err(TransferError::Damaged(_))));
    }
    for other in ["", "version = 1", "\0\u{1}", "[[folder]]"] {
        assert_eq!(read(other), Err(TransferError::NotAnExport));
    }
}

#[test]
fn an_import_is_compared() {
    let (contents, ids) = full();
    let same = Current {
        package: contents.package.clone(),
        secrets: Some(contents.secrets.clone()),
    };
    let plan = Plan::new(contents.clone(), &same);
    assert!(plan.entries.iter().all(|entry| entry.state == State::Same));
    let merged = plan.merge(&all(Choice::Imported), &same).unwrap();
    assert!(merged.is_empty());
    assert!(merged.commands.is_empty());

    let mut other = same.clone();
    let tree = other.package.tree.take().unwrap();
    let mut tree = with_host(&tree, ids["top"], "old.example.net");
    tree.remove(&[ids["b"]]);
    other.package.tree = Some(tree);
    let secrets = other.secrets.as_mut().unwrap();
    let changed = Arc::new(credential("Shared", "other"));
    secrets.credentials.insert(ids["login"], changed);
    secrets.tokens.insert(ids["server"], "other".into());
    let plan = Plan::new(contents, &other);
    let find = |key| plan.entries.iter().find(|entry| entry.key == key).unwrap();
    assert_eq!(find(EntryKey::Item(ids["a"])).state, State::Same);
    let new = find(EntryKey::Item(ids["b"]));
    assert_eq!((new.state, new.name.as_str()), (State::New, "a / b"));
    let top = find(EntryKey::Item(ids["top"]));
    let change = Change::Value {
        what: "host",
        mine: "old.example.net".into(),
        imported: "top.example.net".into(),
    };
    assert_eq!(
        (top.state, &top.changes[..]),
        (State::Conflict, &[change][..])
    );
    // It only says that a secret differs.
    let login = find(EntryKey::Credential(ids["login"]));
    assert_eq!(login.changes, [Change::What("password")]);
    let token = find(EntryKey::Token(ids["server"]));
    assert_eq!(token.changes, [Change::What("token")]);
    assert_eq!(plan.missing_key_files(), ["/nowhere/id_ed25519"]);
    assert_eq!(plan.weak_places(), ["x-a"]);
}

#[test]
fn each_choice_for_conflicts() {
    let (contents, ids) = full();
    let top = ids["top"];
    let mut mine = Current {
        package: contents.package.clone(),
        secrets: Some(contents.secrets.clone()),
    };
    let tree = with_host(mine.package.tree.as_ref().unwrap(), top, "mine.example.net");
    mine.package.tree = Some(tree.clone());
    mine.package.templates.as_mut().unwrap()[0].port = 1;
    mine.package.sets.as_mut().unwrap()[0].rules.clear();
    mine.package.servers.as_mut().unwrap()[0].hide_empty = false;
    mine.package
        .settings
        .as_mut()
        .unwrap()
        .terminal
        .color_scheme = Scheme::BlackAndWhite;
    mine.package.settings.as_mut().unwrap().appearance.theme = Theme::Dark;
    let secrets = mine.secrets.as_mut().unwrap();
    let old = Arc::new(credential("Shared", "mine"));
    secrets.credentials.insert(ids["login"], old);
    let plan = Plan::new(contents.clone(), &mine);

    assert!(plan.merge(&all(Choice::Mine), &mine).unwrap().is_empty());

    let merged = plan.merge(&all(Choice::Imported), &mine).unwrap();
    assert_eq!(merged.package, contents.package);
    let secrets = merged.secrets.unwrap();
    assert_eq!(password_of(&secrets, ids["login"]), PASSWORD);

    let merged = plan.merge(&all(Choice::Both), &mine).unwrap();
    let new = merged.package.tree.unwrap();
    assert_eq!(host_of(&new, top), "mine.example.net");
    let mut items = new.children(None).iter().map(|id| new.get(*id).unwrap());
    let copy = items.find(|i| i.name == "top (imported)").unwrap();
    assert!(matches!(&copy.kind, Kind::Connection { host, .. } if host == "top.example.net"));
    let names = |package: &Option<Vec<Template>>| {
        let all = package.iter().flatten();
        all.map(|t| (t.name.clone(), t.port)).collect::<Vec<_>>()
    };
    let expected = [("Switch".to_owned(), 1), ("Switch (imported)".into(), 2222)];
    assert_eq!(names(&merged.package.templates), expected);
    assert_eq!(merged.package.sets.unwrap().len(), 2);
    let servers = merged.package.servers.unwrap();
    assert_eq!(servers[1].name, "Headquarters (imported)");
    let secrets = merged.secrets.unwrap();
    assert_eq!(secrets.credentials(), 3);
    assert_eq!(password_of(&secrets, ids["login"]), "mine");
    // The token belongs to both.
    assert!(secrets.tokens.contains_key(&servers[0].id));
    assert!(secrets.tokens.contains_key(&servers[1].id));
    // A setting cannot be there twice.
    assert_eq!(merged.package.settings, None);

    // One by one.
    let decisions = Decisions {
        each: [(EntryKey::Item(top), Choice::Imported)].into(),
        ..Decisions::default()
    };
    let merged = plan.merge(&decisions, &mine).unwrap();
    assert_eq!(merged.package.tree, contents.package.tree);
    assert_eq!(merged.package.templates, None);
    assert!(merged.secrets.is_none());
}

#[test]
fn references_follow_a_copy() {
    let (contents, ids) = full();
    let mut mine = Current {
        package: contents.package.clone(),
        secrets: Some(contents.secrets.clone()),
    };
    // Everything that "a" and what is in it refer to is different here.
    let tree = mine.package.tree.as_mut().unwrap();
    let mut a = tree.get(ids["a"]).unwrap().clone();
    a.settings.logging = Some(Logging::Raw);
    tree.edit(ids["a"], a).unwrap();
    tree.remove(&[ids["x-a"]]);
    *tree = with_host(tree, ids["top"], "mine.example.net");
    mine.package.sets.as_mut().unwrap()[0].rules.clear();
    mine.package.servers.as_mut().unwrap()[0].hide_empty = false;
    let old = Arc::new(credential("Shared", "mine"));
    let secrets = mine.secrets.as_mut().unwrap();
    secrets.credentials.insert(ids["login"], old);

    let plan = Plan::new(contents, &mine);
    let merged = plan.merge(&all(Choice::Both), &mine).unwrap();
    let tree = merged.package.tree.unwrap();
    let find = |name: &str| {
        let mut all = tree.walk(None).into_iter().map(|(id, _)| id);
        all.find(|id| tree.get(*id).unwrap().name == name).unwrap()
    };
    let copy = find("a (imported)");
    let settings = &tree.get(copy).unwrap().settings;
    let login = settings.login.as_ref().and_then(Login::credential).unwrap();
    assert_ne!(login, ids["login"]);
    assert_eq!(password_of(&merged.secrets.unwrap(), login), PASSWORD);
    let set = settings.highlight.and_then(Highlight::set).unwrap();
    assert_eq!(merged.package.sets.unwrap()[1].id, set);
    // The new connection is in the copy of its folder.
    let x = tree.get(ids["x-a"]).unwrap();
    assert_eq!(x.parent, Some(copy));
    assert_eq!(x.settings.jump, Some(Jump::Via(find("top (imported)"))));
    let Kind::Connection { origin, .. } = &x.kind else {
        panic!("a folder")
    };
    let server = merged.package.servers.unwrap()[1].id;
    assert_eq!(origin.as_ref().unwrap().server, server);
    // Merging again gives the same.
    let again = plan.merge(&all(Choice::Both), &mine).unwrap();
    assert_eq!(again.package.tree, Some(tree));
}

#[test]
fn replacing_everything_only_concerns_what_the_file_contains() {
    let (contents, ids) = full();
    let current = Current {
        package: contents.package.clone(),
        secrets: Some(contents.secrets.clone()),
    };
    let mut tree = Tree::default();
    tree.add(connection("only", None)).unwrap();
    let replace = Decisions {
        replace: true,
        ..Decisions::default()
    };
    let merged = Plan::new(only_tree(tree.clone()), &current)
        .merge(&replace, &current)
        .unwrap();
    let expected = Package {
        tree: Some(tree),
        ..Package::default()
    };
    assert_eq!(merged.package, expected);
    assert!(merged.secrets.is_none());

    // Without the server, its token goes. The credentials stay.
    let none = Contents {
        package: Package {
            servers: Some(vec![]),
            ..Package::default()
        },
        secrets: Secrets::default(),
    };
    let plan = Plan::new(none, &current);
    let secrets = plan.merge(&replace, &current).unwrap().secrets.unwrap();
    assert_eq!((secrets.credentials(), secrets.tokens()), (2, 0));

    let new = Id::new_v4();
    let one = Contents {
        package: Package::default(),
        secrets: Secrets {
            credentials: [(new, Arc::new(credential("new", "x")))].into(),
            tokens: BTreeMap::new(),
        },
    };
    let plan = Plan::new(one, &current);
    let secrets = plan.merge(&replace, &current).unwrap().secrets.unwrap();
    assert!(secrets.credentials.keys().eq([&new]));
    assert!(secrets.tokens.contains_key(&ids["server"]));
}

#[test]
fn a_saved_token_never_goes_to_another_address() {
    let (contents, ids) = full();
    let id = ids["server"];
    let mut current = Current {
        package: contents.package.clone(),
        secrets: Some(contents.secrets.clone()),
    };
    let import = |address: &str| {
        let mut servers = contents.package.servers.clone().unwrap();
        servers[0].address = address.into();
        Contents {
            package: Package {
                servers: Some(servers),
                ..Package::default()
            },
            secrets: Secrets::default(),
        }
    };
    for (address, stays) in [
        ("https://n.example/other", true),
        ("https://evil.example", false),
        ("http://n.example", false),
        ("https://n.example:444", false),
    ] {
        for replace in [false, true] {
            let decisions = Decisions {
                replace,
                ..all(Choice::Imported)
            };
            let plan = Plan::new(import(address), &current);
            let merged = plan.merge(&decisions, &current).unwrap();
            assert_eq!(merged.package.servers.unwrap()[0].address, address);
            let lost = merged.secrets.map(|s| !s.tokens.contains_key(&id));
            assert_eq!(lost, (!stays).then_some(true), "{address}");
        }
    }
    // With a locked vault the token could not be removed.
    current.secrets = None;
    let contents = import("https://evil.example");
    assert!(merge::needs_vault(&contents, &current));
    let plan = Plan::new(contents, &current);
    let result = plan.merge(&all(Choice::Imported), &current);
    assert_eq!(result.unwrap_err(), VaultError::Locked.into());
}

#[test]
fn imported_commands_are_off_until_confirmed() {
    let line = |text: &str| Some(Commands::from(vec![text.to_owned()]));
    let with = |commands| {
        let mut item = connection("web", None);
        item.settings.commands = commands;
        item
    };
    let id = Id::new_v4();
    let tree = |item: Item| Tree::from_items([(id, item)]).unwrap();
    let current = |item| Current {
        package: only_tree(tree(item)).package,
        secrets: None,
    };
    let merge = |mine, imported| {
        let current = current(mine);
        let plan = Plan::new(only_tree(tree(imported)), &current);
        plan.merge(&all(Choice::Imported), &current).unwrap()
    };
    let mut merged = merge(with(None), with(line("reboot")));
    let commands = |merged: &Merged| {
        let tree = merged.package.tree.as_ref().unwrap();
        tree.effective(id, |s| &s.commands).value
    };
    assert_eq!(merged.commands[0].lines, ["reboot"]);
    assert!(commands(&merged).to_send().is_empty());
    merged.switch_on(&[CommandsPlace::Item(id)]);
    assert_eq!(commands(&merged).to_send(), ["reboot"]);

    // The same lines were confirmed here before.
    let mut renamed = with(line("ls"));
    renamed.name = "other".into();
    let merged = merge(with(line("ls")), renamed);
    assert!(merged.commands.is_empty());
    assert_eq!(commands(&merged).to_send(), ["ls"]);
    assert_eq!(merge(with(line("ls")), with(line("rm"))).commands.len(), 1);

    // Off also stops what is set further up.
    let mut top = folder("top", None);
    top.settings.commands = line("from above");
    let (top_id, mut inside) = (Id::new_v4(), with(line("own")));
    inside.parent = Some(top_id);
    inside.settings.commands.as_mut().unwrap().off = true;
    let tree = Tree::from_items([(top_id, top), (id, inside)]).unwrap();
    let value = tree.effective(id, |s| &s.commands).value;
    assert!(value.to_send().is_empty());
}

#[test]
fn a_part_of_the_tree_keeps_the_folders_around() {
    let (contents, ids) = full();
    let tree = contents.package.tree.unwrap();
    let part = part_of_tree(&tree, &[ids["x-a"]]);
    let left: Vec<_> = part.walk(None).into_iter().map(|(id, _)| id).collect();
    assert_eq!(left, [ids["a"], ids["x-a"]]);
    let login = |tree: &Tree| tree.effective(ids["x-a"], |s| &s.login).value;
    assert_eq!(login(&part), login(&tree));
    let package = only_tree(part.clone()).package;
    assert_eq!(package.used_credentials(), [ids["login"]].into());
    assert_eq!(package.missing_jumps(), [ids["top"]].into());

    // It can be imported all the same, but a loop cannot.
    let empty = Current {
        package: only_tree(Tree::default()).package,
        secrets: None,
    };
    let plan = Plan::new(only_tree(part), &empty);
    let merged = plan.merge(&Decisions::default(), &empty).unwrap();
    let tree = merged.package.tree.unwrap();
    assert!(matches!(
        tree.jumps(ids["x-a"]),
        Err(TreeError::LostJump(_))
    ));
    let (a, b) = (Id::new_v4(), Id::new_v4());
    let via = |name, id| {
        let mut item = connection(name, None);
        item.settings.jump = Some(Jump::Via(id));
        item
    };
    let tree = Tree::from_items([(a, via("a", b)), (b, via("b", a))]).unwrap();
    let plan = Plan::new(only_tree(tree), &empty);
    let result = plan.merge(&Decisions::default(), &empty);
    assert!(matches!(result, Err(TransferError::DoesNotFit(_))));
}

#[test]
fn replaced_items_keep_their_place() {
    let (tree, ids) = sample();
    let current = Current {
        package: only_tree(tree.clone()).package,
        secrets: None,
    };
    let mut new = tree.clone();
    let mut a = new.get(ids["a"]).unwrap().clone();
    a.name = "renamed".into();
    new.edit(ids["a"], a).unwrap();
    let before = new.clone();
    let mut b = new.get(ids["b"]).unwrap().clone();
    b.parent = None;
    new.edit(ids["b"], b).unwrap();
    for new in [before, new] {
        let plan = Plan::new(only_tree(new.clone()), &current);
        let merged = plan.merge(&all(Choice::Imported), &current).unwrap();
        assert_eq!(merged.package.tree, Some(new));
    }
}

#[tokio::test]
async fn an_import_can_be_undone() {
    let mut computer = Computer::new();
    computer.vault.create(MASTER.into()).await.unwrap();
    let mine = computer
        .vault
        .save(None, credential("mine", "mine"))
        .await
        .unwrap();
    let (tree, _) = sample();
    computer.current().await;
    computer
        .storage
        .save_tree(tree.clone().into())
        .await
        .unwrap();
    let before = computer.all_files();
    assert_eq!(computer.transfer.can_undo().await, None);

    let (contents, ids) = full();
    computer.import(contents, &Decisions::default()).await;
    assert_ne!(computer.all_files(), before);
    // Also after a restart, and without the master password.
    computer = Computer::at(computer.folder);
    computer.vault.look().await.unwrap();
    let undo = computer.transfer.can_undo().await;
    assert_eq!(undo, Some(Undo { is_changed: false }));
    for name in ["data/before-import", "data/before-import/vault.bin"] {
        let mode = fs::metadata(computer.path(name)).unwrap().permissions();
        assert_eq!(mode.mode() & 0o077, 0, "{name}");
    }
    // How the window looks is no change, and stays.
    let looks = WindowState {
        tree_width: Some(300),
        ..WindowState::default()
    };
    computer.storage.save_window(looks.clone()).await.unwrap();
    let undo = computer.transfer.can_undo().await;
    assert_eq!(undo, Some(Undo { is_changed: false }));
    let mut current = computer.current().await.package.tree.unwrap();
    current.add(folder("later", None)).unwrap();
    computer.storage.save_tree(current.into()).await.unwrap();
    let undo = computer.transfer.can_undo().await;
    assert_eq!(undo, Some(Undo { is_changed: true }));

    computer.vault.unlock(MASTER.into()).await.unwrap();
    assert!(computer.vault.get(ids["login"]).is_ok());
    computer.transfer.undo().await.unwrap();
    // The vault stays open, with what was in it.
    assert_eq!(computer.vault.status(), Status::Open);
    assert!(computer.vault.get(mine).is_ok());
    assert!(computer.vault.get(ids["login"]).is_err());
    let now = computer.all_files();
    assert_eq!(now[..4], before[..4]);
    assert_eq!(now[5], before[5]);
    assert_eq!(computer.storage.load_window().await.unwrap(), looks);
    assert_eq!(computer.storage.load_tree().await.unwrap(), tree);
    assert_eq!(computer.transfer.can_undo().await, None);
    let again = computer.transfer.undo().await;
    assert_eq!(again, Err(TransferError::NothingToUndo));
    // And it can be used as before.
    computer
        .vault
        .save(None, credential("b", "b"))
        .await
        .unwrap();
}

#[tokio::test]
async fn a_failed_import_changes_nothing() {
    let computer = Computer::new();
    computer.vault.create(MASTER.into()).await.unwrap();
    let mut tree = Tree::default();
    tree.add(connection("first", None)).unwrap();
    computer
        .import(only_tree(tree), &Decisions::default())
        .await;
    let (contents, ids) = full();
    let current = computer.current().await;
    let plan = Plan::new(contents, &current);
    let merged = plan.merge(&Decisions::default(), &current).unwrap();
    // The servers are written after the vault, the sets and the tree.
    let servers = computer.path("config/inventories.toml");
    fs::write(&servers, "version = 1\n# another program\n").unwrap();
    let before = computer.all_files();
    let result = computer.transfer.import(merged).await;
    assert!(matches!(
        result,
        Err(TransferError::File(StorageError::ChangedOnDisk { .. }))
    ));
    assert_eq!(computer.all_files(), before);
    assert_eq!(computer.vault.status(), Status::Open);
    assert!(computer.vault.get(ids["login"]).is_err());
    // The import before can still be undone.
    let undo = computer.transfer.can_undo().await;
    assert_eq!(undo, Some(Undo { is_changed: false }));
    computer.transfer.undo().await.unwrap();
    assert!(computer.storage.load_tree().await.unwrap().is_empty());
}

#[tokio::test]
async fn a_new_master_password_removes_the_copy_of_the_vault() {
    let computer = Computer::new();
    computer.vault.create(MASTER.into()).await.unwrap();
    let (contents, _) = full();
    computer.import(contents, &Decisions::default()).await;
    assert!(computer.transfer.can_undo().await.is_some());
    computer
        .vault
        .change_password(MASTER.into(), "another master".into())
        .await
        .unwrap();
    assert_eq!(computer.transfer.can_undo().await, None);
    assert!(!computer.path("data/before-import").exists());
}

#[tokio::test]
async fn undo_does_not_touch_files_of_a_newer_version() {
    let computer = Computer::new();
    let (tree, _) = sample();
    computer
        .import(only_tree(tree), &Decisions::default())
        .await;
    let path = computer.path("config/connections.toml");
    fs::write(&path, "version = 9\n").unwrap();
    let result = computer.transfer.undo().await;
    assert!(matches!(
        result,
        Err(TransferError::File(StorageError::Newer { version: 9, .. }))
    ));
    assert_eq!(fs::read_to_string(&path).unwrap(), "version = 9\n");
    assert!(computer.transfer.can_undo().await.is_some());
}

#[test]
fn settings_outside_the_limits_are_refused() {
    let mut settings = AppSettings::default();
    settings.appearance.theme = Theme::Light;
    settings.terminal.font = Some("Monospace 14".into());
    let package = |settings: &AppSettings| Package {
        settings: Some(settings.clone()),
        ..Package::default()
    };
    let good = write_package(&package(&settings)).unwrap();
    let read = read_package(&good).unwrap();
    assert_eq!(read.settings.as_ref(), Some(&settings));
    settings.terminal.scrollback_lines = u32::MAX;
    let bad = write_package(&package(&settings)).unwrap();
    let result = read_package(&bad);
    assert!(matches!(result, Err(TransferError::Damaged(_))));
}

fn own_login(password: &str) -> Credential {
    let mut credential = credential("", password);
    credential.is_own = true;
    credential
}

/// A connection, and a device of an inventory server, each with its own login.
async fn with_own_logins(computer: &Computer) -> (Package, Id, [Id; 2]) {
    computer.vault.create(MASTER.into()).await.unwrap();
    let vault = &computer.vault;
    let first = vault.save(None, own_login(PASSWORD)).await.unwrap();
    let second = vault.save(None, own_login("MARKER-two")).await.unwrap();
    let mut tree = Tree::default();
    let mut item = connection("web", None);
    item.settings.login = Some(Login::Own { id: first });
    let web = tree.add(item).unwrap();
    let mut server = Server {
        name: "HQ".into(),
        address: "https://n.example".into(),
        ..Server::empty("netbox")
    };
    let settings = Settings {
        login: Some(Login::Own { id: second }),
        ..Settings::default()
    };
    server.set_device("device", "7", "sw-07", settings);
    let package = Package {
        tree: Some(tree),
        servers: Some(vec![server]),
        ..Package::default()
    };
    // The files have to be read before they can be written.
    computer.current().await;
    let storage = &computer.storage;
    let tree = package.tree.clone().unwrap();
    storage.save_tree(tree.into()).await.unwrap();
    let servers = package.servers.clone().unwrap();
    storage.save_servers(servers).await.unwrap();
    (package, web, [first, second])
}

#[tokio::test]
async fn own_logins_go_with_an_encrypted_export_only() {
    let (first, second) = (Computer::new(), Computer::new());
    let (package, web, [login, of_device]) = with_own_logins(&first).await;
    assert_eq!(package.used_credentials(), [login, of_device].into());
    for name in ["config/connections.toml", "config/inventories.toml"] {
        let file = first.file(name).unwrap();
        assert!(!contains(&file, "MARKER") && !contains(&file, "deploy"));
    }
    let path = first.path("export.toml");
    let plain = first.transfer.export_plain(package.clone(), path.clone());
    plain.await.unwrap();
    let bytes = fs::read(&path).unwrap();
    assert!(!contains(&bytes, "MARKER") && !contains(&bytes, "deploy"));

    let used = package.used_credentials();
    let secrets = first.vault.take_out(used, [].into(), MASTER.into());
    let secrets = secrets.await.unwrap();
    let contents = Contents { package, secrets };
    let path = first.path("export.ropewalk");
    let export = first
        .transfer
        .export_encrypted(contents.clone(), PASSPHRASE.into(), path.clone());
    export.await.unwrap();
    assert!(!contains(&fs::read(&path).unwrap(), "MARKER"));

    second.vault.create(MASTER.into()).await.unwrap();
    let received = second.transfer.receive(path).await.unwrap();
    let opened = second.transfer.open(received, Some(PASSPHRASE.into()));
    let opened = opened.await.unwrap();
    let plan = Plan::new(opened.clone(), &second.current().await);
    let names: Vec<_> = plan.entries.iter().map(|entry| &*entry.name).collect();
    assert!(names.contains(&"Own login of web"), "{names:?}");
    assert!(names.contains(&"Own login of HQ / sw-07"), "{names:?}");
    second.import(opened, &Decisions::default()).await;
    let tree = second.storage.load_tree().await.unwrap();
    let found = tree.get(web).unwrap().settings.login.clone();
    assert_eq!(found, Some(Login::Own { id: login }));
    let secrets = second.vault.secrets().unwrap();
    assert_eq!(password_of(&secrets, login), PASSWORD);
    // Still offered to nobody else.
    assert!(second.vault.list().unwrap().is_empty());
    // Everything in the file is replaced, but not logins of other entries.
    let mine = second.vault.save(None, own_login("mine")).await.unwrap();
    let replace = Decisions {
        replace: true,
        ..Decisions::default()
    };
    second.import(contents, &replace).await;
    assert!(second.vault.get(mine).is_ok());
}

#[tokio::test]
async fn unused_own_logins_are_removed() {
    let computer = Computer::new();
    let (_, web, [login, of_device]) = with_own_logins(&computer).await;
    let (vault, transfer) = (&computer.vault, &computer.transfer);
    let shared = vault.save(None, credential("a", "a")).await.unwrap();
    let kept = vault.save(None, own_login("kept")).await.unwrap();
    // Both are named in the files, and one by the window.
    let forget = || transfer.forget_unused_logins([kept].into());
    assert_eq!(forget().await, Ok(0));
    // An import makes a copy of the file, which can be brought back.
    let mut tree = Tree::default();
    tree.add(folder("imported", None)).unwrap();
    computer
        .import(only_tree(tree), &Decisions::default())
        .await;
    let mut tree = computer.storage.load_tree().await.unwrap();
    tree.remove(&[web]);
    computer
        .storage
        .save_tree(tree.clone().into())
        .await
        .unwrap();
    assert_eq!(forget().await, Ok(0));
    // With the next import, that copy is gone.
    let mut more = Tree::default();
    more.add(folder("more", None)).unwrap();
    computer
        .import(only_tree(more), &Decisions::default())
        .await;
    vault.lock();
    assert_eq!(forget().await, Ok(0));
    vault.unlock(MASTER.into()).await.unwrap();
    assert_eq!(forget().await, Ok(1));
    assert!(vault.get(login).is_err());
    for id in [of_device, kept, shared] {
        assert!(vault.get(id).is_ok());
    }
    // A file that cannot be read may name them, so nothing is removed.
    fs::remove_file(computer.path("config/inventories.toml")).unwrap();
    fs::create_dir(computer.path("config/inventories.toml")).unwrap();
    assert!(forget().await.is_err());
    assert!(vault.get(of_device).is_ok());
}
