//! Credentials from the vault, used by connections in the tree.

// This file does not need all of it.
#[allow(dead_code)]
mod server;

use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use ropewalk_core::known_hosts::KnownHosts;
use ropewalk_core::session::{
    End, Event, HostKeyChoice, Options, Prompt, Session, SessionError, Sessions, TerminalSize,
};
use ropewalk_core::settings::{Login, Settings};
use ropewalk_core::storage::Storage;
use ropewalk_core::transfer::{Contents, Current, Decisions, Package, Plan, Transfer};
use ropewalk_core::tree::{Id, Item, Kind, Tree};
use ropewalk_core::vault::{Credential, Secret, Vault};
use russh::keys::ssh_key::LineEnding;
use server::{Setup, TestServer, new_key};
use tokio::runtime::Handle;
use tokio::time::timeout;
use tracing_subscriber::filter::{LevelFilter, Targets};
use tracing_subscriber::prelude::*;

const MASTER: &str = "MARKER-master-password";

fn password(password: &str) -> Credential {
    Credential {
        name: "Shared".into(),
        user: "tester".into(),
        secret: Secret::Password(password.into()),
        is_own: false,
    }
}

fn item(name: &str, parent: Option<Id>, login: Option<Login>, port: Option<u16>) -> Item {
    Item {
        name: name.into(),
        parent,
        settings: Settings {
            login,
            ..Settings::default()
        },
        kind: match port {
            None => Kind::Folder,
            Some(port) => Kind::Connection {
                host: "127.0.0.1".into(),
                port,
                notes: String::new(),
                origin: None,
            },
        },
    }
}

/// What the window does to open a connection, with the settings of this moment.
fn options(tree: &Tree, id: Id, vault: &Vault, folder: &Path) -> Options {
    let size = TerminalSize {
        columns: 80,
        rows: 24,
    };
    let hosts = KnownHosts::new(folder.join("known_hosts"));
    let mut options = Options::new(tree.target(id).unwrap(), hosts, size);
    let login = tree.effective(id, |s| &s.login).value;
    if let Some(credential) = login.credential() {
        options.use_credential(&vault.get(credential).unwrap());
    }
    options
}

/// Connects and answers questions with `typed`. Returns how it went and how
/// often a secret was asked for.
async fn connect(options: Options, typed: &[&str]) -> (Result<(), SessionError>, usize) {
    let (_session, events) = Session::start(&Sessions::new(Handle::current()), options);
    let (mut typed, mut asked) = (typed.iter(), 0);
    loop {
        let event = timeout(Duration::from_secs(20), events.recv()).await;
        match event.expect("no event in time").unwrap() {
            Event::Connected => return (Ok(()), asked),
            Event::Disconnected(End::Failed(error)) => return (Err(error), asked),
            Event::Disconnected(End::Finished { .. } | End::Killed) => panic!("ended"),
            Event::Prompt(Prompt::HostKey(_, reply)) => reply.send(HostKeyChoice::AcceptOnce),
            Event::Prompt(Prompt::Secret { reply, .. }) => {
                asked += 1;
                if let Some(text) = typed.next() {
                    reply.send((*text).into());
                }
            }
            Event::Prompt(_) => panic!("unexpected question"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn one_credential_for_several_connections_and_its_change() {
    let folder = tempfile::tempdir().unwrap();
    let (old, new) = (
        TestServer::start(Setup::password("old")).await,
        TestServer::start(Setup::password("new")).await,
    );
    let vault = Vault::new(Handle::current(), Some(folder.path().into()));
    vault.create(MASTER.into()).await.unwrap();
    let id = vault.save(None, password("old")).await.unwrap();
    let login = Some(Login::Credential { id });

    let mut tree = Tree::default();
    let top = tree.add(item("top", None, login.clone(), None)).unwrap();
    let sub = tree.add(item("sub", Some(top), None, None)).unwrap();
    let mut connections = |port| {
        [
            tree.add(item("direct", None, login.clone(), Some(port))),
            tree.add(item("in folder", Some(top), None, Some(port))),
            tree.add(item("deeper", Some(sub), None, Some(port))),
        ]
        .map(Result::unwrap)
    };
    let (to_old, to_new) = (connections(old.port), connections(new.port));

    for connection in to_old {
        let options = options(&tree, connection, &vault, folder.path());
        assert_eq!(connect(options, &[]).await, (Ok(()), 0));
    }
    assert_eq!(*old.user.lock().unwrap(), "tester");
    assert_eq!(old.logins.load(Ordering::SeqCst), 3);

    // After the change, the same connections use the new password.
    vault.save(Some(id), password("new")).await.unwrap();
    for connection in to_new {
        let options = options(&tree, connection, &vault, folder.path());
        assert_eq!(connect(options, &[]).await, (Ok(()), 0));
    }
    let options = options(&tree, to_old[2], &vault, folder.path());
    assert_eq!(connect(options, &[]).await.0, Err(SessionError::Cancelled));
}

#[tokio::test]
async fn a_saved_password_is_tried_once_and_counts() {
    let folder = tempfile::tempdir().unwrap();
    let server = TestServer::start(Setup::password("right")).await;
    let size = TerminalSize {
        columns: 80,
        rows: 24,
    };
    let hosts = KnownHosts::new(folder.path().join("known_hosts"));
    let target = format!("x@127.0.0.1:{}", server.port).parse().unwrap();
    let mut options = Options::new(target, hosts, size);
    options.use_credential(&password("wrong"));
    let (result, asked) = connect(options.clone(), &["right"]).await;
    assert_eq!((result, asked), (Ok(()), 1));
    assert_eq!(*server.user.lock().unwrap(), "tester");

    server.logins.store(0, Ordering::SeqCst);
    let (result, asked) = connect(options.clone(), &["a", "b", "right"]).await;
    assert_eq!(result, Err(SessionError::LoginFailed { attempts: 3 }));
    assert_eq!((asked, server.logins.load(Ordering::SeqCst)), (2, 3));

    // The same if the server asks for the password itself.
    let server = TestServer::start(Setup {
        questions: Some(("right", "")),
        ..Setup::default()
    })
    .await;
    options.target.port = server.port;
    options.use_credential(&password("right"));
    assert_eq!(connect(options, &[]).await, (Ok(()), 0));
}

#[tokio::test]
async fn a_key_file_with_a_saved_passphrase() {
    let folder = tempfile::tempdir().unwrap();
    let key = new_key();
    let server = TestServer::start(Setup::key(&key)).await;
    let path = folder.path().join("key");
    let mut random = russh::keys::key::safe_rng();
    let locked = key.encrypt(&mut random, "sesame").unwrap();
    std::fs::write(&path, locked.to_openssh(LineEnding::LF).unwrap()).unwrap();
    let credential = |passphrase: Option<&str>| Credential {
        name: "Key".into(),
        user: "tester".into(),
        secret: Secret::KeyFile {
            path: path.to_str().unwrap().into(),
            passphrase: passphrase.map(Into::into),
        },
        is_own: false,
    };
    let size = TerminalSize {
        columns: 80,
        rows: 24,
    };
    let hosts = KnownHosts::new(folder.path().join("known_hosts"));
    let target = format!("x@127.0.0.1:{}", server.port).parse().unwrap();
    let mut options = Options::new(target, hosts, size);
    for (saved, typed, expected) in [
        (Some("sesame"), &[][..], 0),
        (Some("wrong"), &["sesame"], 1),
        (None, &["sesame"], 1),
    ] {
        options.use_credential(&credential(saved));
        let result = connect(options.clone(), typed).await;
        assert_eq!(result, (Ok(()), expected), "{saved:?}");
    }
}

/// Collects what would go to the log of the app.
#[derive(Clone, Default)]
struct Log(Arc<Mutex<Vec<u8>>>);

impl std::io::Write for Log {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// All secrets contain "MARKER". It must appear in no file, no log line and
/// no error text. The names of credentials are private as well.
#[test]
fn no_secret_is_written_anywhere() {
    let log = Log::default();
    let writer = log.clone();
    // The same filter as in the app, but with everything from our own code.
    let filter = Targets::new()
        .with_default(LevelFilter::WARN)
        .with_target("ropewalk_core", LevelFilter::TRACE);
    // For all threads. No other test in this file needs a log of its own.
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .with_writer(move || writer.clone())
                .with_filter(filter),
        )
        .init();
    let folder = tempfile::tempdir().unwrap();
    let runtime = tokio::runtime::Runtime::new().unwrap();
    let errors = runtime.block_on(use_secrets(folder.path()));

    let mut files = 0;
    let check = |name: &str, bytes: &[u8]| {
        for secret in ["MARKER", "PRIVATE-NAME"] {
            let found = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!found, "{secret} found in {name}");
        }
    };
    for part in ["config", "data"] {
        for entry in std::fs::read_dir(folder.path().join(part)).unwrap() {
            let path = entry.unwrap().path();
            check(&path.display().to_string(), &std::fs::read(&path).unwrap());
            files += 1;
        }
    }
    // Two files with their backups, and the settings.
    assert_eq!(files, 5);
    let log = log.0.lock().unwrap();
    // It did record something.
    assert!(String::from_utf8_lossy(&log).contains("session connected"));
    check("the log", &log);
    assert!(errors.len() > 10);
    for error in errors {
        check("an error text", error.as_bytes());
    }
}

/// Uses everything that handles secrets, also in ways that fail. Returns the
/// texts of all errors.
async fn use_secrets(folder: &Path) -> Vec<String> {
    let mut errors = Vec::new();
    let mut note = |error: &dyn std::error::Error| {
        errors.push(error.to_string());
        errors.push(format!("{error:?}"));
    };
    let data = folder.join("data");
    let vault = Vault::new(Handle::current(), Some(data.clone()));
    note(&vault.create("MARKER".into()).await.unwrap_err());
    vault.create(MASTER.into()).await.unwrap();
    let named = |mut credential: Credential| {
        credential.name = "PRIVATE-NAME".into();
        credential
    };
    let good = named(password("MARKER-right"));
    let id = vault.save(None, good.clone()).await.unwrap();
    let wrong = vault.save(None, named(password("MARKER-wrong"))).await;
    let wrong = wrong.unwrap();
    let key_path = folder.join("key");
    let mut random = russh::keys::key::safe_rng();
    let key = new_key().encrypt(&mut random, "MARKER-other").unwrap();
    std::fs::write(&key_path, key.to_openssh(LineEnding::LF).unwrap()).unwrap();
    let mut key = good.clone();
    key.secret = Secret::KeyFile {
        path: key_path.to_str().unwrap().into(),
        passphrase: Some("MARKER-passphrase".into()),
    };
    let key = vault.save(None, key).await.unwrap();
    let mut bad = good.clone();
    bad.secret = Secret::Password(format!("MARKER{}", "x".repeat(20_000)).as_str().into());
    note(&vault.save(None, bad).await.unwrap_err());

    let server = TestServer::start(Setup::password("MARKER-right")).await;
    let storage = Storage::new(Handle::current(), Some(folder.join("config")), None);
    storage.load_tree().await.unwrap();
    let mut tree = Tree::default();
    let ids = [id, wrong, key].map(|id| {
        let login = Some(Login::Credential { id });
        let connection = item("web", None, login, Some(server.port));
        tree.add(connection).unwrap()
    });
    storage.save_tree(Arc::new(tree.clone())).await.unwrap();
    tree.add(item("folder", None, None, None)).unwrap();
    storage.save_tree(Arc::new(tree.clone())).await.unwrap();
    storage
        .save_vault_settings(Default::default())
        .await
        .unwrap();

    let typed = ["MARKER-typed", "MARKER-typed", "MARKER-typed"];
    for (at, connection) in ids.into_iter().enumerate() {
        let options = options(&tree, connection, &vault, folder);
        errors_of(&options, &mut note);
        let (result, _) = connect(options, &typed).await;
        match result {
            Ok(()) => assert_eq!(at, 0),
            Err(error) => note(&error),
        }
    }

    let refused = vault.change_password("MARKER-wrong".into(), MASTER.into());
    note(&refused.await.unwrap_err());
    let new = "MARKER-new-master";
    vault
        .change_password(MASTER.into(), new.into())
        .await
        .unwrap();
    // Makes a backup again.
    vault.save(Some(id), good).await.unwrap();
    vault.lock();
    note(&vault.unlock(MASTER.into()).await.unwrap_err());
    note(&vault.save(None, password("MARKER")).await.unwrap_err());
    note(&vault.get(id).unwrap_err());
    errors
}

/// Options are passed around, so printing them must be harmless too.
fn errors_of(options: &Options, note: &mut dyn FnMut(&dyn std::error::Error)) {
    note(&std::io::Error::other(format!("{options:?}")));
}

/// Two computers, each with its own files. Only the export goes from one to
/// the other.
#[tokio::test]
async fn an_exported_credential_logs_in_on_another_computer() {
    let server = TestServer::start(Setup::password("MARKER-exported")).await;
    let folders = [tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap()];
    let [(_, first, export), (storage, second, import)] = folders.each_ref().map(|folder| {
        let place = |name: &str| Some(folder.path().join(name));
        let storage = Storage::new(Handle::current(), place("config"), place("cache"));
        let vault = Vault::new(Handle::current(), place("data"));
        let transfer = Transfer::new(storage.clone(), vault.clone());
        (storage, vault, transfer)
    });
    first.create(MASTER.into()).await.unwrap();
    let id = first.save(None, password("MARKER-exported")).await.unwrap();
    let login = Some(Login::Credential { id });
    let mut tree = Tree::default();
    let top = tree.add(item("top", None, login, None)).unwrap();
    let connection = item("web", Some(top), None, Some(server.port));
    let connection = tree.add(connection).unwrap();
    let package = Package {
        tree: Some(tree),
        ..Package::default()
    };
    let secrets = first.take_out(package.used_credentials(), [].into(), MASTER.into());
    let contents = Contents {
        secrets: secrets.await.unwrap(),
        package,
    };
    let path = folders[1].path().join("export.ropewalk");
    let passphrase = "a passphrase for the file";
    export
        .export_encrypted(contents, passphrase.into(), path.clone())
        .await
        .unwrap();

    second.create("quite another one".into()).await.unwrap();
    let received = import.receive(path).await.unwrap();
    let contents = import.open(received, Some(passphrase.into()));
    let contents = contents.await.unwrap();
    let current = Current {
        package: Package {
            tree: Some(storage.load_tree().await.unwrap()),
            ..Package::default()
        },
        secrets: import.secrets(),
    };
    let plan = Plan::new(contents, &current);
    let merged = plan.merge(&Decisions::default(), &current).unwrap();
    import.import(merged).await.unwrap();

    let tree = storage.load_tree().await.unwrap();
    let options = options(&tree, connection, &second, folders[1].path());
    assert_eq!(connect(options, &[]).await, (Ok(()), 0));
    assert_eq!(*server.user.lock().unwrap(), "tester");
}

/// Entered for a folder, and for one connection inside that needs another one.
#[tokio::test]
async fn own_logins_are_inherited_and_used() {
    let folder = tempfile::tempdir().unwrap();
    let server = TestServer::start(Setup::password("MARKER-own")).await;
    let vault = Vault::new(Handle::current(), Some(folder.path().into()));
    vault.create(MASTER.into()).await.unwrap();
    let mut own = password("MARKER-own");
    own.name.clear();
    own.is_own = true;
    let right = vault.save(None, own).await.unwrap();
    let mut other = password("MARKER-other");
    other.name.clear();
    other.is_own = true;
    let wrong = vault.save(None, other).await.unwrap();
    let mut tree = Tree::default();
    let login = |id| Some(Login::Own { id });
    let top = tree.add(item("top", None, login(right), None)).unwrap();
    let port = Some(server.port);
    let inherits = tree.add(item("inherits", Some(top), None, port)).unwrap();
    let nearer = tree.add(item("nearer", Some(top), login(wrong), port));
    let nearer = nearer.unwrap();
    let with = |id| options(&tree, id, &vault, folder.path());
    assert_eq!(connect(with(inherits), &[]).await, (Ok(()), 0));
    assert_eq!(*server.user.lock().unwrap(), "tester");
    let refused = connect(with(nearer), &[]).await;
    assert_eq!(refused.0, Err(SessionError::Cancelled));
}
