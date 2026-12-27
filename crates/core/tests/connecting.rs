//! The SSH agent, jump hosts and commands after login, against `russh` servers
//! and an agent inside the test process.

// This file does not need all of it.
#[allow(dead_code)]
mod server;

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::{Duration, Instant};

use async_channel::Receiver;
use ropewalk_core::Target;
use ropewalk_core::algorithms::{Algorithms, Selection};
use ropewalk_core::known_hosts::KnownHosts;
use ropewalk_core::session::{
    AgentLogin, End, Event, Hop, HostKeyChoice, HostKeyProblem, JumpLogin, Options, Prompt,
    Session, SessionError, Sessions, TerminalSize,
};
use ropewalk_core::settings::{Jump, Login, Settings};
use ropewalk_core::tree::{Id, Item, Kind, Tree};
use ropewalk_core::vault::{Credential, Secret};
use russh::keys::signature::Signer;
use russh::keys::ssh_encoding::Encode;
use russh::keys::{HashAlg, PrivateKey};
use server::{Setup, TestServer, new_key};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::UnixListener;
use tokio::runtime::Handle;
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(20);

struct Fixture {
    folder: tempfile::TempDir,
    sessions: Sessions,
}

impl Fixture {
    fn new() -> Self {
        Self::with_pause(Duration::from_secs(60))
    }

    fn with_pause(pause: Duration) -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
            sessions: Sessions::with_jump_pause(Handle::current(), pause),
        }
    }

    fn hosts(&self) -> KnownHosts {
        KnownHosts::new(self.folder.path().join("known_hosts"))
    }

    fn options(&self, server: &TestServer, jumps: &[Hop]) -> Options {
        let size = TerminalSize {
            columns: 80,
            rows: 24,
        };
        let mut options = Options::new(target(server), self.hosts(), size);
        options.jumps = jumps.to_vec();
        options
    }

    fn start(&self, options: Options, answers: &[(&str, &'static str)]) -> User {
        let (session, events) = Session::start(&self.sessions, options);
        User {
            session: Some(session),
            events,
            answers: answers
                .iter()
                .map(|(who, answer)| ((*who).to_owned(), *answer))
                .collect(),
            credentials: HashMap::new(),
            refuse_key_of: None,
            asked: Vec::new(),
            keys: Vec::new(),
            notices: Vec::new(),
            output: String::new(),
            started: false,
        }
    }
}

fn target(server: &TestServer) -> Target {
    format!("tester@127.0.0.1:{}", server.port).parse().unwrap()
}

fn hop(name: &str, server: &TestServer) -> Hop {
    Hop {
        id: Id::new_v4(),
        name: name.into(),
        target: target(server),
        login: JumpLogin::Ask,
        algorithms: Algorithms::default(),
    }
}

/// Plays the user. Answers belong to the host that asks: a part of the name of
/// the hop, or "" for a connection without jump hosts.
struct User {
    session: Option<Session>,
    events: Receiver<Event>,
    answers: HashMap<String, &'static str>,
    credentials: HashMap<Id, Arc<Credential>>,
    refuse_key_of: Option<&'static str>,
    /// Who asked for a password.
    asked: Vec<String>,
    /// Who presented a host key, and why it was asked.
    keys: Vec<(String, HostKeyProblem)>,
    notices: Vec<String>,
    output: String,
    started: bool,
}

impl User {
    async fn step(&mut self) -> Option<Result<(), End>> {
        let event = timeout(PATIENCE, self.events.recv())
            .await
            .expect("no event in time")
            .expect("events ended without a reason");
        match event {
            Event::Connected => return Some(Ok(())),
            Event::Disconnected(end) => return Some(Err(end)),
            Event::Output(bytes) => self.output += &String::from_utf8_lossy(&bytes),
            Event::Started => self.started = true,
            Event::Notice(text) => self.notices.push(text),
            Event::Prompt(Prompt::HostKey(prompt, reply)) => {
                let who = prompt.hop.unwrap_or_default();
                let refuse = self.refuse_key_of.is_some_and(|name| who.contains(name));
                reply.send(if refuse {
                    HostKeyChoice::Cancel
                } else {
                    HostKeyChoice::AcceptAndSave
                });
                self.keys.push((who, prompt.problem));
            }
            Event::Prompt(Prompt::Secret { hop, reply, .. }) => {
                let who = hop.unwrap_or_default();
                let mut answers = self.answers.iter();
                if let Some((_, answer)) = answers.find(|(name, _)| who.contains(*name)) {
                    reply.send((*answer).into());
                }
                self.asked.push(who);
            }
            Event::Prompt(Prompt::Credential { id, reply }) => {
                reply.send(self.credentials.get(&id).cloned());
            }
            Event::Prompt(_) => panic!("unexpected question"),
            _ => {}
        }
        None
    }

    async fn result(&mut self) -> Result<(), SessionError> {
        loop {
            match self.step().await {
                Some(Ok(())) => return Ok(()),
                Some(Err(End::Failed(error))) => return Err(error),
                Some(Err(End::Finished { .. } | End::Killed)) => panic!("ended"),
                None => {}
            }
        }
    }

    async fn error(&mut self) -> SessionError {
        loop {
            if let Err(error) = self.result().await {
                return error;
            }
        }
    }

    async fn until_output(&mut self, text: &str) {
        while !self.output.contains(text) {
            assert!(self.step().await.is_none(), "ended before {text:?}");
        }
    }

    fn type_text(&self, text: &str) {
        self.session.as_ref().unwrap().send(text.into()).unwrap();
    }
}

async fn until(what: &str, condition: impl Fn() -> bool) {
    timeout(PATIENCE, async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    })
    .await
    .unwrap_or_else(|_| panic!("not in time: {what}"));
}

fn count(counter: &AtomicUsize) -> usize {
    counter.load(Ordering::SeqCst)
}

// SSH agent

/// An agent with these keys. It says no to everything else.
struct TestAgent {
    socket: PathBuf,
    /// Refuses to sign, like an agent whose user says no.
    refuses: Arc<AtomicBool>,
}

impl TestAgent {
    fn start(fixture: &Fixture, keys: Vec<PrivateKey>) -> Self {
        let socket = fixture.folder.path().join("agent");
        let listener = UnixListener::bind(&socket).unwrap();
        let refuses = Arc::<AtomicBool>::default();
        let (keys, refusing) = (Arc::new(keys), refuses.clone());
        tokio::spawn(async move {
            while let Ok((mut stream, _)) = listener.accept().await {
                let (keys, refusing) = (keys.clone(), refusing.clone());
                tokio::spawn(async move {
                    while let Ok(length) = stream.read_u32().await {
                        let mut request = vec![0; length as usize];
                        stream.read_exact(&mut request).await.unwrap();
                        let answer = answer(&request, &keys, refusing.load(Ordering::SeqCst));
                        stream.write_u32(answer.len() as u32).await.unwrap();
                        stream.write_all(&answer).await.unwrap();
                    }
                });
            }
        });
        Self { socket, refuses }
    }

    fn login(&self, key: Option<&PrivateKey>) -> AgentLogin {
        AgentLogin {
            socket: Some(self.socket.clone()),
            key: key.map(fingerprint),
        }
    }
}

fn fingerprint(key: &PrivateKey) -> String {
    key.public_key().fingerprint(HashAlg::Sha256).to_string()
}

fn put(to: &mut Vec<u8>, bytes: &[u8]) {
    to.extend((bytes.len() as u32).to_be_bytes());
    to.extend(bytes);
}

fn take<'a>(from: &mut &'a [u8]) -> &'a [u8] {
    let (length, rest) = from.split_at(4);
    let length = u32::from_be_bytes(length.try_into().unwrap()) as usize;
    let (bytes, rest) = rest.split_at(length);
    *from = rest;
    bytes
}

fn answer(request: &[u8], keys: &[PrivateKey], refuses: bool) -> Vec<u8> {
    match request[0] {
        11 => {
            let mut answer = vec![12];
            answer.extend((keys.len() as u32).to_be_bytes());
            for (number, key) in keys.iter().enumerate() {
                put(&mut answer, &key.public_key().to_bytes().unwrap());
                put(&mut answer, format!("key {number}\n").as_bytes());
            }
            answer
        }
        13 if !refuses => {
            let mut rest = &request[1..];
            let (blob, data) = (take(&mut rest), take(&mut rest));
            let key = keys
                .iter()
                .find(|key| key.public_key().to_bytes().unwrap() == blob)
                .unwrap();
            let mut answer = vec![14];
            put(
                &mut answer,
                &key.try_sign(data).unwrap().encode_vec().unwrap(),
            );
            answer
        }
        _ => vec![5],
    }
}

#[tokio::test]
async fn agent_with_and_without_a_chosen_key() {
    let fixture = Fixture::new();
    let keys: Vec<_> = (0..4).map(|_| new_key()).collect();
    let server = TestServer::start(Setup::key(&keys[2])).await;
    let agent = TestAgent::start(&fixture, keys.clone());

    let listed = fixture.sessions.agent_keys(Some(agent.socket.clone()));
    let listed = listed.await.unwrap();
    assert_eq!(listed.len(), 4);
    assert_eq!(listed[1].fingerprint, fingerprint(&keys[1]));
    assert_eq!(listed[1].comment.trim(), "key 1");

    let mut options = fixture.options(&server, &[]);
    options.agent = Some(agent.login(None));
    let mut user = fixture.start(options.clone(), &[]);
    assert_eq!(user.result().await, Ok(()));

    let before = count(&server.logins);
    options.agent = Some(agent.login(Some(&keys[2])));
    let mut user = fixture.start(options.clone(), &[]);
    assert_eq!(user.result().await, Ok(()));
    assert_eq!(count(&server.logins), before + 1);

    // The chosen key is wrong. The right one is there, but must not be used.
    options.agent = Some(agent.login(Some(&keys[0])));
    let mut user = fixture.start(options.clone(), &[]);
    assert_eq!(user.result().await, Err(SessionError::KeyRefused));

    let other = new_key();
    options.agent = Some(agent.login(Some(&other)));
    let mut user = fixture.start(options.clone(), &[]);
    let fingerprint = fingerprint(&other);
    assert_eq!(
        user.result().await,
        Err(SessionError::AgentKeyMissing { fingerprint })
    );

    agent.refuses.store(true, Ordering::SeqCst);
    options.agent = Some(agent.login(Some(&keys[2])));
    let mut user = fixture.start(options, &[]);
    assert_eq!(user.result().await, Err(SessionError::AgentRefused));
}

#[tokio::test]
async fn at_most_five_keys_of_the_agent_are_tried() {
    let fixture = Fixture::new();
    let keys: Vec<_> = (0..7).map(|_| new_key()).collect();
    let mut setup = Setup::key(&keys[5]);
    setup.password = Some("right");
    let server = TestServer::start(setup).await;
    let agent = TestAgent::start(&fixture, keys);
    let mut options = fixture.options(&server, &[]);
    options.agent = Some(agent.login(None));
    // The sixth key would work. The password is asked for instead.
    let mut user = fixture.start(options, &[("", "right")]);
    assert_eq!(user.result().await, Ok(()));
    assert_eq!(user.asked.len(), 1);
}

#[tokio::test]
async fn agent_without_keys_or_no_agent() {
    let fixture = Fixture::new();
    let server = TestServer::start(Setup::password("right")).await;
    let agent = TestAgent::start(&fixture, Vec::new());
    let mut options = fixture.options(&server, &[]);
    options.agent = Some(agent.login(None));
    let mut user = fixture.start(options.clone(), &[]);
    assert_eq!(user.result().await, Err(SessionError::AgentEmpty));
    let mut socket = None;
    for expected in ["SSH_AUTH_SOCK is not set", "cannot be reached"] {
        options.agent = Some(AgentLogin { socket, key: None });
        let error = fixture.start(options.clone(), &[]).error().await;
        assert!(error.to_string().contains(expected), "{error}");
        socket = Some("/nonexistent/agent".into());
    }
}

// Jump hosts

#[tokio::test]
async fn two_jump_hosts_check_every_key_and_name_who_asks() {
    let fixture = Fixture::new();
    let one = TestServer::start(Setup::password("first")).await;
    let two = TestServer::start(Setup::password("second")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let jumps = [hop("one", &one), hop("two", &two)];
    let answers = [
        ("“one”, 1 of 2", "first"),
        ("host “two”, 2 of 2", "second"),
        ("Behind the jump host “two”", "third"),
    ];
    let mut user = fixture.start(fixture.options(&last, &jumps), &answers);
    assert_eq!(user.result().await, Ok(()));
    user.type_text("hello");
    user.until_output("hello").await;
    let who: Vec<_> = user.keys.iter().map(|(who, _)| who.as_str()).collect();
    let expected = [
        "Jump host “one”, 1 of 2",
        "Jump host “two”, 2 of 2",
        "Behind the jump host “two”",
    ];
    assert_eq!(who, expected);
    assert_eq!(user.asked, expected);
    let hosts = fixture.hosts();
    for server in [&one, &two, &last] {
        let known = hosts.stored_types("127.0.0.1", server.port).unwrap();
        assert_eq!(known.len(), 1);
    }
    // Only one connection each: the way really leads through them.
    assert_eq!(
        (count(&one.total), count(&two.total), count(&last.total)),
        (1, 1, 1)
    );
}

#[tokio::test]
async fn wrong_host_key_on_the_second_hop() {
    let fixture = Fixture::new();
    let one = TestServer::start(Setup::password("first")).await;
    let two = TestServer::start(Setup::password("second")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let other = new_key();
    let hosts = fixture.hosts();
    hosts
        .add("127.0.0.1", two.port, other.public_key())
        .unwrap();
    let jumps = [hop("one", &one), hop("two", &two)];
    let mut user = fixture.start(fixture.options(&last, &jumps), &[("one", "first")]);
    user.refuse_key_of = Some("two");
    let error = user.error().await;
    assert_eq!(
        error,
        SessionError::At {
            place: "Jump host “two”".into(),
            reason: Box::new(SessionError::HostKeyNotAccepted),
        }
    );
    let (_, problem) = &user.keys[1];
    assert!(matches!(problem, HostKeyProblem::Changed { .. }));
    assert_eq!(count(&two.logins), 0);
    assert_eq!(count(&last.total), 0);
}

#[tokio::test]
async fn sessions_behind_a_jump_host_ask_for_its_login_once() {
    let fixture = Fixture::new();
    let one = TestServer::start(Setup::password("first")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let options = fixture.options(&last, &[hop("one", &one)]);
    let answers = [("Jump host “one”", "first"), ("Behind", "third")];
    // Two at the same moment, and one later.
    let mut a = fixture.start(options.clone(), &answers);
    let mut b = fixture.start(options.clone(), &answers);
    let results = tokio::join!(a.result(), b.result());
    assert_eq!(results, (Ok(()), Ok(())));
    let mut c = fixture.start(options.clone(), &answers);
    assert_eq!(c.result().await, Ok(()));
    let asked = [&a, &b, &c].map(|user| user.asked.clone()).concat();
    let for_jump = asked.iter().filter(|who| who.starts_with("Jump")).count();
    assert_eq!(for_jump, 1);
    assert_eq!((count(&one.total), count(&last.total)), (1, 3));

    // The one that logged in goes away. The others stay.
    drop(a);
    until("a closed", || count(&last.open) == 2).await;
    b.type_text("still here");
    b.until_output("still here").await;

    // With other settings, it is another connection.
    let mut other = options;
    other.jumps[0].target.user = Some("somebody".into());
    let mut d = fixture.start(other, &answers);
    assert_eq!(d.result().await, Ok(()));
    assert_eq!(count(&one.total), 2);
}

#[tokio::test]
async fn when_the_first_session_is_closed_the_next_one_asks() {
    let fixture = Fixture::new();
    let one = TestServer::start(Setup::password("first")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let options = fixture.options(&last, &[hop("one", &one)]);
    let mut a = fixture.start(options.clone(), &[]);
    // Stop at the first question.
    loop {
        match a.events.recv().await.unwrap() {
            Event::Prompt(prompt) => {
                let mut b = fixture.start(
                    options.clone(),
                    &[("Jump host “one”", "first"), ("Behind", "third")],
                );
                tokio::time::sleep(Duration::from_millis(50)).await;
                a.session = None;
                drop(prompt);
                assert_eq!(b.result().await, Ok(()));
                break;
            }
            _ => continue,
        }
    }
}

#[tokio::test]
async fn a_failed_login_at_a_jump_host_counts_for_all_who_wait() {
    let fixture = Fixture::new();
    let one = TestServer::start(Setup::password("first")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let options = fixture.options(&last, &[hop("one", &one)]);
    let mut a = fixture.start(options.clone(), &[("one", "wrong")]);
    let mut b = fixture.start(options, &[("one", "wrong")]);
    let expected = SessionError::At {
        place: "Jump host “one”".into(),
        reason: Box::new(SessionError::LoginFailed { attempts: 3 }),
    };
    assert_eq!(
        tokio::join!(a.error(), b.error()),
        (expected.clone(), expected)
    );
    assert_eq!(count(&one.logins), 3);
}

#[tokio::test]
async fn a_dropped_jump_host_is_the_reason_for_all_behind_it() {
    let fixture = Fixture::new();
    let one = TestServer::start(Setup::password("first")).await;
    let two = TestServer::start(Setup::password("second")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let jumps = [hop("one", &one), hop("two", &two)];
    let answers = [
        ("Jump host “one”", "first"),
        ("Jump host “two”", "second"),
        ("Behind", "third"),
    ];
    let options = fixture.options(&last, &jumps);
    let mut a = fixture.start(options.clone(), &answers);
    assert_eq!(a.result().await, Ok(()));
    let mut b = fixture.start(options.clone(), &answers);
    assert_eq!(b.result().await, Ok(()));
    one.drop_all();
    let expected = SessionError::At {
        place: "Jump host “one”".into(),
        reason: Box::new(SessionError::ClosedByServer("going down".into())),
    };
    assert_eq!(a.error().await, expected);
    assert_eq!(b.error().await, expected);
    // Connecting again makes new connections.
    let mut c = fixture.start(options, &answers);
    assert_eq!(c.result().await, Ok(()));
    assert_eq!((count(&one.total), count(&two.total)), (2, 2));
}

#[tokio::test]
async fn errors_name_the_hop() {
    let fixture = Fixture::new();
    let mut setup = Setup::password("first");
    setup.no_forwarding = true;
    let closed = TestServer::start(setup).await;
    let open = TestServer::start(Setup::password("first")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let answers = [("Jump host", "first"), ("Behind", "wrong")];
    let run = async |server: &TestServer, options: Options| {
        let mut options = options;
        options.jumps = vec![hop("bastion", server)];
        fixture.start(options, &answers).error().await.to_string()
    };
    let error = run(&closed, fixture.options(&last, &[])).await;
    assert!(error.contains("“bastion” could not connect"), "{error}");
    assert!(error.contains("does not allow"), "{error}");
    let mut options = fixture.options(&last, &[]);
    options.target.port = 1;
    let error = run(&open, options).await;
    assert!(
        error.contains("“bastion” could not connect to 127.0.0.1:1"),
        "{error}"
    );
    let error = run(&open, fixture.options(&last, &[])).await;
    let place = format!("127.0.0.1:{} behind “bastion”: ", last.port);
    assert!(error.starts_with(&place), "{error}");
}

#[tokio::test]
async fn an_unused_jump_host_closes_after_a_pause() {
    let fixture = Fixture::with_pause(Duration::from_millis(400));
    let one = TestServer::start(Setup::password("first")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let options = fixture.options(&last, &[hop("one", &one)]);
    let answers = [("Jump host “one”", "first"), ("Behind", "third")];
    let mut a = fixture.start(options.clone(), &answers);
    assert_eq!(a.result().await, Ok(()));
    // Longer than the pause, but in use.
    tokio::time::sleep(Duration::from_millis(600)).await;
    assert_eq!(count(&one.open), 1);
    drop(a);
    until("session closed", || count(&last.open) == 0).await;
    let mut b = fixture.start(options, &answers);
    assert_eq!(b.result().await, Ok(()));
    assert_eq!(count(&one.total), 1);
    drop(b);
    until("jump host closed", || count(&one.open) == 0).await;
    timeout(PATIENCE, fixture.sessions.all_ended())
        .await
        .unwrap();
}

#[tokio::test]
async fn quitting_closes_jump_hosts_at_once() {
    let fixture = Fixture::new();
    let one = TestServer::start(Setup::password("first")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let options = fixture.options(&last, &[hop("one", &one)]);
    let mut a = fixture.start(
        options,
        &[("Jump host “one”", "first"), ("Behind", "third")],
    );
    assert_eq!(a.result().await, Ok(()));
    drop(a);
    fixture.sessions.quit();
    let ended = timeout(Duration::from_secs(5), fixture.sessions.all_ended());
    ended.await.expect("the jump host is still connected");
    until("jump host closed", || count(&one.open) == 0).await;
}

#[tokio::test]
async fn a_jump_host_with_a_credential() {
    let fixture = Fixture::new();
    let one = TestServer::start(Setup::password("first")).await;
    let last = TestServer::start(Setup::password("third")).await;
    let id = Id::new_v4();
    let mut jump = hop("one", &one);
    jump.login = JumpLogin::Credential(id);
    jump.target.user = None;
    let options = fixture.options(&last, &[jump]);
    let credential = Credential {
        name: "Jump".into(),
        user: "from-vault".into(),
        secret: Secret::Password("first".into()),
        is_own: false,
    };
    let mut user = fixture.start(options, &[("Behind", "third")]);
    user.credentials.insert(id, Arc::new(credential));
    assert_eq!(user.result().await, Ok(()));
    assert_eq!(user.asked.len(), 1);
    assert_eq!(*one.user.lock().unwrap(), "from-vault");
}

#[test]
fn hops_come_from_the_tree() {
    let item = |name: &str, jump: Option<Id>, login: Option<Login>| Item {
        name: name.into(),
        parent: None,
        settings: Settings {
            jump: jump.map(Jump::Via),
            login,
            ..Settings::default()
        },
        kind: Kind::Connection {
            host: format!("{name}.example.net"),
            port: 22,
            notes: String::new(),
            origin: None,
        },
    };
    let mut tree = Tree::default();
    let agent = Login::Agent {
        user: "me".into(),
        key: None,
    };
    let one = tree.add(item("one", None, Some(agent))).unwrap();
    let mut second = item("two", Some(one), None);
    let all = Algorithms::Own(Selection::new(|_| true));
    second.settings.algorithms = Some(all.clone());
    let two = tree.add(second).unwrap();
    let last = tree.add(item("last", Some(two), None)).unwrap();
    let hops = Hop::chain(&tree, last, Some("/agent".into())).unwrap();
    let names: Vec<_> = hops.iter().map(|hop| hop.name.as_str()).collect();
    assert_eq!(names, ["one", "two"]);
    assert_eq!(hops[0].target.to_string(), "me@one.example.net");
    assert!(matches!(&hops[0].login, JumpLogin::Agent(a) if a.socket == Some("/agent".into())));
    assert_eq!(hops[1].login, JumpLogin::Ask);
    // Each host has its own.
    assert_eq!(hops[0].algorithms, Algorithms::default());
    assert_eq!(hops[1].algorithms, all);
}

// Commands after login

#[tokio::test]
async fn commands_are_sent_when_the_shell_is_ready() {
    let fixture = Fixture::new();
    let mut setup = Setup::password("right");
    setup.greeting = Some("welcome $ ");
    let server = TestServer::start(setup).await;
    let mut options = fixture.options(&server, &[]);
    options.commands = vec!["cd /srv".into(), "ls".into()];
    // The second time is a reconnect.
    for connection in 1..=2 {
        let mut user = fixture.start(options.clone(), &[("", "right")]);
        assert_eq!(user.result().await, Ok(()));
        let start = Instant::now();
        // Typed too early, so it has to wait. The answer of the terminal must not.
        user.type_text("typed");
        user.type_text("\x1b[1;1R");
        let expected = b"\x1b[1;1Rcd /srv\rls\rtyped";
        let received = || {
            let received = server.received.lock().unwrap();
            received.get(&connection).cloned().unwrap_or_default()
        };
        until("commands", || received().len() >= expected.len()).await;
        assert_eq!(received(), expected);
        let after = start.elapsed();
        assert!(after >= Duration::from_millis(400), "{after:?}");
        assert!(after < Duration::from_secs(4), "{after:?}");
    }
}

#[tokio::test]
async fn a_session_has_started_after_greeting_and_commands() {
    let fixture = Fixture::new();
    let mut setup = Setup::password("right");
    setup.greeting = Some("welcome $ ");
    let server = TestServer::start(setup).await;
    for (commands, length) in [(vec![], 0), (vec!["flood 100".into()], 100)] {
        let mut options = fixture.options(&server, &[]);
        options.commands = commands;
        let mut user = fixture.start(options, &[("", "right")]);
        assert_eq!(user.result().await, Ok(()));
        assert!(!user.started);
        let start = Instant::now();
        while !user.started {
            assert_eq!(user.step().await, None);
        }
        // All of it came before.
        let (_, after_greeting) = user.output.split_once("welcome $ ").unwrap();
        assert_eq!(after_greeting.len(), length);
        let after = start.elapsed();
        assert!(after >= Duration::from_millis(400), "{after:?}");
        assert!(after < Duration::from_secs(4), "{after:?}");
        // It does not hold up what is typed.
        user.type_text("hello");
        user.until_output("hello").await;
    }
}

#[tokio::test]
async fn commands_do_not_wait_forever_for_a_silent_shell() {
    let fixture = Fixture::new();
    let mut setup = Setup::password("right");
    setup.silent = true;
    let server = TestServer::start(setup).await;
    let mut options = fixture.options(&server, &[]);
    options.commands = vec!["ls".into()];
    let mut user = fixture.start(options, &[("", "right")]);
    assert_eq!(user.result().await, Ok(()));
    let start = Instant::now();
    until("commands", || {
        server.received.lock().unwrap().contains_key(&1)
    })
    .await;
    let after = start.elapsed();
    assert!(after >= Duration::from_millis(4500), "{after:?}");
}
