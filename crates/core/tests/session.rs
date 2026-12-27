//! Sessions against a `russh` server that runs inside the test process.
//! Known hosts are always a temporary file.

// This file does not need all of it.
#[allow(dead_code)]
mod server;

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use async_channel::Receiver;
use ropewalk_core::Target;
use ropewalk_core::broadcast::{Candidate, Choice, Lines};
use ropewalk_core::highlight::HighlightSet;
use ropewalk_core::known_hosts::KnownHosts;
use ropewalk_core::log::{self, LocalTime};
use ropewalk_core::session::{
    End, Event, HostKeyChoice, HostKeyProblem, Options, Prompt, Session, SessionError, Sessions,
    TerminalSize,
};
use ropewalk_core::settings::Logging;
use russh::keys::ssh_key::LineEnding;
use server::{Setup, TestServer, new_key};
use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::time::timeout;

const PATIENCE: Duration = Duration::from_secs(20);

/// Plays the user: answers prompts and remembers what it saw.
struct User {
    session: Option<Session>,
    events: Receiver<Event>,
    host_key: HostKeyChoice,
    secrets: Vec<&'static str>,
    host_key_problems: Vec<HostKeyProblem>,
    notes: Vec<Option<String>>,
    notices: Vec<String>,
    /// Who logged in.
    names: Vec<String>,
    /// How often a log was started, and why one failed.
    logs: usize,
    log_problems: Vec<String>,
    output: Vec<u8>,
}

struct Fixture {
    folder: tempfile::TempDir,
}

impl Fixture {
    fn new() -> Self {
        Self {
            folder: tempfile::tempdir().unwrap(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.folder.path().join(name)
    }

    fn hosts(&self) -> KnownHosts {
        KnownHosts::new(self.path("known_hosts"))
    }

    fn options(&self, port: u16) -> Options {
        let target: Target = format!("tester@127.0.0.1:{port}").parse().unwrap();
        Options::new(
            target,
            self.hosts(),
            TerminalSize {
                columns: 80,
                rows: 24,
            },
        )
    }
}

impl User {
    fn start(options: Options, secrets: &[&'static str]) -> Self {
        let sessions = Sessions::new(tokio::runtime::Handle::current());
        Self::start_in(&sessions, options, secrets)
    }

    fn start_in(sessions: &Sessions, options: Options, secrets: &[&'static str]) -> Self {
        let (session, events) = Session::start(sessions, options);
        Self {
            session: Some(session),
            events,
            host_key: HostKeyChoice::AcceptOnce,
            secrets: secrets.to_vec(),
            host_key_problems: Vec::new(),
            notes: Vec::new(),
            notices: Vec::new(),
            names: Vec::new(),
            logs: 0,
            log_problems: Vec::new(),
            output: Vec::new(),
        }
    }

    fn host_key(mut self, choice: HostKeyChoice) -> Self {
        self.host_key = choice;
        self
    }

    fn next_secret(&mut self) -> Option<String> {
        (!self.secrets.is_empty()).then(|| self.secrets.remove(0).to_owned())
    }

    /// Handles one event. Returns the end once there is one.
    async fn step(&mut self) -> Option<Result<(), End>> {
        let event = timeout(PATIENCE, self.events.recv())
            .await
            .expect("no event in time")
            .expect("events ended without a reason");
        match event {
            Event::LoggedIn { user } => self.names.push(user),
            Event::Connected => return Some(Ok(())),
            Event::Disconnected(end) => return Some(Err(end)),
            Event::Output(bytes) => self.output.extend(bytes),
            Event::Notice(text) => self.notices.push(text),
            Event::LogStarted => self.logs += 1,
            Event::LogFailed(reason) => self.log_problems.push(reason),
            Event::Prompt(Prompt::HostKey(prompt, reply)) => {
                assert!(prompt.fingerprint.starts_with("SHA256:"));
                self.host_key_problems.push(prompt.problem);
                reply.send(self.host_key);
            }
            Event::Prompt(Prompt::Credential { .. }) => panic!("no jump host has one"),
            Event::Prompt(Prompt::Secret { note, reply, .. }) => {
                self.notes.push(note);
                if let Some(secret) = self.next_secret() {
                    reply.send(secret.into());
                }
            }
            Event::Prompt(Prompt::Login { note, reply, .. }) => {
                self.notes.push(note);
                if let (Some(user), Some(password)) = (self.next_secret(), self.next_secret()) {
                    reply.send((user, password.into()));
                }
            }
            Event::Prompt(Prompt::Questions {
                questions,
                note,
                reply,
                ..
            }) => {
                self.notes.push(note);
                let answers: Vec<_> = questions
                    .iter()
                    .filter_map(|_| self.next_secret().map(Into::into))
                    .collect();
                reply.send(answers);
            }
            Event::Connecting | Event::WaitingForUser | Event::Started => {}
        }
        None
    }

    async fn connected(&mut self) -> Result<(), End> {
        loop {
            if let Some(result) = self.step().await {
                return result;
            }
        }
    }

    async fn end(&mut self) -> End {
        loop {
            if let Some(Err(end)) = self.step().await {
                return end;
            }
        }
    }

    async fn error(&mut self) -> SessionError {
        match self.end().await {
            End::Failed(error) => error,
            End::Finished { .. } | End::Killed => panic!("the session ended normally"),
        }
    }

    async fn until_output(&mut self, text: &str) {
        while !String::from_utf8_lossy(&self.output).contains(text) {
            assert!(self.step().await.is_none(), "ended before {text:?}");
        }
    }

    fn type_text(&self, text: &str) {
        self.session.as_ref().unwrap().send(text.into()).unwrap();
    }
}

fn write_key(path: &Path, key: &russh::keys::PrivateKey) {
    std::fs::write(path, key.to_openssh(LineEnding::LF).unwrap().as_bytes()).unwrap();
}

#[tokio::test]
async fn password_shell_resize_and_exit() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let mut user = User::start(fixture.options(server.port), &["right"]);
    user.connected().await.unwrap();
    user.until_output("pty xterm-256color 80x24").await;
    user.type_text("hello");
    user.until_output("hello").await;
    let size = TerminalSize {
        columns: 132,
        rows: 50,
    };
    user.session.as_ref().unwrap().resize(size);
    user.until_output("size 132x50").await;
    user.type_text("exit\r");
    assert_eq!(
        user.end().await,
        End::Finished {
            exit_status: Some(7)
        }
    );
}

#[tokio::test]
async fn tells_a_killed_shell_from_one_that_ended() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let without_status = End::Finished { exit_status: None };
    for (line, end) in [("leave\r", without_status), ("kill\r", End::Killed)] {
        let mut user = User::start(fixture.options(server.port), &["right"]);
        user.connected().await.unwrap();
        user.type_text(line);
        assert_eq!(user.end().await, end);
    }
}

#[tokio::test]
async fn wrong_password_gives_three_attempts() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let mut user = User::start(fixture.options(server.port), &["a", "b", "c", "right"]);
    assert_eq!(
        user.error().await,
        SessionError::LoginFailed { attempts: 3 }
    );
    assert_eq!(user.secrets, ["right"], "a fourth attempt was made");
    assert_eq!(user.notes[0], None);
    assert!(user.notes[2].as_ref().unwrap().contains("Attempt 3 of 3"));

    let mut user = User::start(fixture.options(server.port), &["a", "right"]);
    user.connected().await.unwrap();
}

#[tokio::test]
async fn typing_before_the_login_is_dropped() {
    let server = TestServer::start(Setup::password("right")).await;
    let mut user = User::start(Fixture::new().options(server.port), &["right"]);
    user.type_text("typed-too-early");
    user.connected().await.unwrap();
    user.type_text("typed-later");
    user.until_output("typed-later").await;
    assert!(!String::from_utf8_lossy(&user.output).contains("too-early"));
}

#[tokio::test]
async fn cancelled_password() {
    let server = TestServer::start(Setup::password("right")).await;
    let mut user = User::start(Fixture::new().options(server.port), &[]);
    assert_eq!(user.error().await, SessionError::Cancelled);
}

#[tokio::test]
async fn keyboard_interactive_with_two_questions() {
    let server = TestServer::start(Setup {
        questions: Some(("right", "123456")),
        ..Setup::default()
    })
    .await;
    let fixture = Fixture::new();
    let mut user = User::start(
        fixture.options(server.port),
        &["right", "000000", "right", "123456"],
    );
    user.connected().await.unwrap();
    assert_eq!(user.notes.len(), 2);
}

#[tokio::test]
async fn key_file_with_and_without_passphrase() {
    let key = new_key();
    let server = TestServer::start(Setup::key(&key)).await;
    let fixture = Fixture::new();
    let mut options = fixture.options(server.port);

    options.key_file = Some(fixture.path("plain"));
    write_key(&fixture.path("plain"), &key);
    let mut user = User::start(options.clone(), &[]);
    user.connected().await.unwrap();

    options.key_file = Some(fixture.path("locked"));
    let locked = key
        .encrypt(&mut russh::keys::key::safe_rng(), "sesame")
        .unwrap();
    write_key(&fixture.path("locked"), &locked);
    let mut user = User::start(options.clone(), &["wrong", "sesame"]);
    user.connected().await.unwrap();
    assert!(
        user.notes[1]
            .as_ref()
            .unwrap()
            .contains("passphrase was wrong")
    );

    let mut user = User::start(options, &["x", "y", "z"]);
    assert!(matches!(
        user.error().await,
        SessionError::WrongPassphrase { .. }
    ));
}

#[tokio::test]
async fn key_file_problems() {
    let server = TestServer::start(Setup::key(&new_key())).await;
    let fixture = Fixture::new();
    let mut options = fixture.options(server.port);

    // No key given: none is searched for, and the message says what to do.
    let mut user = User::start(options.clone(), &[]);
    assert_eq!(user.error().await, SessionError::KeyNeeded);

    options.key_file = Some(fixture.path("missing"));
    let mut user = User::start(options.clone(), &[]);
    let error = user.error().await;
    assert!(
        matches!(error, SessionError::KeyFileUnreadable { .. }),
        "{error}"
    );

    std::fs::write(fixture.path("text"), "secret-looking text").unwrap();
    options.key_file = Some(fixture.path("text"));
    let mut user = User::start(options.clone(), &[]);
    let error = user.error().await;
    assert!(
        matches!(error, SessionError::KeyFileInvalid { .. }),
        "{error}"
    );
    assert!(!error.to_string().contains("secret-looking"));

    write_key(&fixture.path("other"), &new_key());
    options.key_file = Some(fixture.path("other"));
    let mut user = User::start(options, &[]);
    assert_eq!(user.error().await, SessionError::KeyRefused);
}

#[tokio::test]
async fn refused_key_falls_back_to_password() {
    let setup = Setup {
        key: Some(new_key().public_key().clone()),
        ..Setup::password("right")
    };
    let server = TestServer::start(setup).await;
    let fixture = Fixture::new();
    let mut options = fixture.options(server.port);
    write_key(&fixture.path("other"), &new_key());
    options.key_file = Some(fixture.path("other"));
    let mut user = User::start(options, &["right"]);
    user.connected().await.unwrap();
    assert!(
        user.notes[0]
            .as_ref()
            .unwrap()
            .contains("did not accept the key")
    );
}

#[tokio::test]
async fn unknown_host_key_is_saved_only_when_asked() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let connect = |choice| User::start(fixture.options(server.port), &["right"]).host_key(choice);

    let mut user = connect(HostKeyChoice::Cancel);
    assert_eq!(user.error().await, SessionError::HostKeyNotAccepted);
    assert_eq!(
        server.logins.load(Ordering::SeqCst),
        0,
        "login data was sent too early"
    );
    assert_eq!(user.secrets.len(), 1);

    connect(HostKeyChoice::AcceptOnce)
        .connected()
        .await
        .unwrap();
    assert!(!fixture.hosts().path().exists());

    let mut user = connect(HostKeyChoice::AcceptAndSave);
    user.connected().await.unwrap();
    assert_eq!(user.host_key_problems, [HostKeyProblem::Unknown]);

    let mut user = connect(HostKeyChoice::Cancel);
    user.connected().await.unwrap();
    assert!(
        user.host_key_problems.is_empty(),
        "asked again for a saved key"
    );
}

#[tokio::test]
async fn changed_host_key_asks_and_can_be_replaced() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let hosts = fixture.hosts();
    hosts
        .add("127.0.0.1", server.port, new_key().public_key())
        .unwrap();
    let before = std::fs::read(hosts.path()).unwrap();
    let connect = |choice| User::start(fixture.options(server.port), &["right"]).host_key(choice);
    let changed = HostKeyProblem::Changed {
        file: hosts.path().to_owned(),
        lines: vec![1],
    };

    let mut user = connect(HostKeyChoice::Cancel);
    assert_eq!(user.error().await, SessionError::HostKeyNotAccepted);
    assert_eq!(user.host_key_problems, [changed]);
    assert_eq!(
        server.logins.load(Ordering::SeqCst),
        0,
        "login data was sent too early"
    );

    connect(HostKeyChoice::AcceptOnce)
        .connected()
        .await
        .unwrap();
    assert_eq!(std::fs::read(hosts.path()).unwrap(), before);

    connect(HostKeyChoice::AcceptAndSave)
        .connected()
        .await
        .unwrap();
    let mut user = connect(HostKeyChoice::Cancel);
    user.connected().await.unwrap();
    assert!(user.host_key_problems.is_empty());
}

#[tokio::test]
async fn revoked_host_key_is_refused_without_asking() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let key = server.host_key.to_openssh().unwrap();
    std::fs::write(
        fixture.path("known_hosts"),
        format!("127.0.0.1 {key}\n@revoked * {key}\n"),
    )
    .unwrap();
    let mut user = User::start(fixture.options(server.port), &["right"]);
    assert!(matches!(
        user.error().await,
        SessionError::HostKeyRevoked { line: 2, .. }
    ));
    assert!(user.host_key_problems.is_empty());
}

#[tokio::test]
async fn unreadable_known_hosts_stops_the_connection() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    std::fs::create_dir(fixture.path("known_hosts")).unwrap();
    let mut user = User::start(fixture.options(server.port), &["right"]);
    assert!(matches!(user.error().await, SessionError::KnownHosts(_)));
}

#[tokio::test]
async fn sudden_disconnect() {
    let server = TestServer::start(Setup::password("right")).await;
    let mut user = User::start(Fixture::new().options(server.port), &["right"]);
    user.connected().await.unwrap();
    user.type_text("drop\r");
    assert_eq!(user.error().await, SessionError::ConnectionLost);
}

/// The network goes away without a word, as with a pulled cable.
#[tokio::test]
async fn frozen_connection_is_noticed() {
    let server = TestServer::start(Setup::password("right")).await;
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut options = Fixture::new().options(proxy.local_addr().unwrap().port());
    options.keepalive_interval = Duration::from_millis(200);
    let (freeze, frozen) = tokio::sync::oneshot::channel::<()>();
    let forward = tokio::spawn(async move {
        let (mut client, _) = proxy.accept().await.unwrap();
        let mut upstream = tokio::net::TcpStream::connect(("127.0.0.1", server.port))
            .await
            .unwrap();
        tokio::select! {
            _ = tokio::io::copy_bidirectional(&mut client, &mut upstream) => {}
            _ = frozen => {}
        }
        // Keep the sockets open, but forward nothing any more.
        std::future::pending::<()>().await;
    });
    let mut user = User::start(options, &["right"]);
    user.connected().await.unwrap();
    // Alive while keepalives are answered.
    assert!(
        timeout(Duration::from_millis(1500), user.end())
            .await
            .is_err()
    );
    freeze.send(()).unwrap();
    assert_eq!(user.error().await, SessionError::NotResponding);
    forward.abort();
}

#[tokio::test]
async fn unreachable_hosts() {
    let fixture = Fixture::new();
    let port = {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let error = User::start(fixture.options(port), &[]).error().await;
    assert!(matches!(error, SessionError::Refused { .. }), "{error}");

    let mut options = fixture.options(22);
    options.target.host = "ropewalk-test.invalid".into();
    let error = User::start(options, &[]).error().await;
    assert!(
        matches!(error, SessionError::NameNotFound { .. }),
        "{error}"
    );
}

/// A server that accepts the connection and then says nothing.
#[tokio::test]
async fn silent_server_times_out_and_nothing_stays_open() {
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let mut options = Fixture::new().options(listener.local_addr().unwrap().port());
    options.connect_timeout = Duration::from_secs(1);

    let mut user = User::start(options.clone(), &[]);
    let (mut socket, _) = listener.accept().await.unwrap();
    assert_eq!(user.error().await, SessionError::Timeout { seconds: 1 });
    let mut rest = Vec::new();
    timeout(PATIENCE, socket.read_to_end(&mut rest))
        .await
        .expect("still open")
        .ok();

    // The same when the user closes the window first.
    options.connect_timeout = Duration::from_secs(600);
    let mut user = User::start(options, &[]);
    let (mut socket, _) = listener.accept().await.unwrap();
    user.session = None;
    timeout(PATIENCE, socket.read_to_end(&mut rest))
        .await
        .expect("still open")
        .ok();
}

#[tokio::test]
async fn waiting_for_the_user_does_not_count_as_timeout() {
    let server = TestServer::start(Setup::password("right")).await;
    let mut options = Fixture::new().options(server.port);
    options.connect_timeout = Duration::from_secs(1);
    let (_session, events) =
        Session::start(&Sessions::new(tokio::runtime::Handle::current()), options);
    loop {
        match timeout(PATIENCE, events.recv()).await.unwrap().unwrap() {
            Event::Prompt(Prompt::HostKey(_, reply)) => {
                tokio::time::sleep(Duration::from_millis(1800)).await;
                reply.send(HostKeyChoice::AcceptOnce);
            }
            Event::Prompt(_) => break,
            Event::Disconnected(end) => panic!("{end:?}"),
            _ => {}
        }
    }
}

#[tokio::test]
async fn closing_a_session_ends_the_connection() {
    let server = TestServer::start(Setup::password("right")).await;
    let mut user = User::start(Fixture::new().options(server.port), &["right"]);
    user.connected().await.unwrap();
    assert_eq!(server.open.load(Ordering::SeqCst), 1);
    user.session = None;
    timeout(PATIENCE, async {
        while server.open.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("connection still open");
}

/// Five connect at the same time, and the others wait.
#[tokio::test]
async fn sessions_in_the_background_connect_in_turn() {
    let silent = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let sessions = Sessions::new(tokio::runtime::Handle::current());
    let options = |port| Options {
        in_turn: true,
        ..fixture.options(port)
    };
    let (mut stuck, mut sockets) = (Vec::new(), Vec::new());
    for _ in 0..5 {
        let port = silent.local_addr().unwrap().port();
        stuck.push(User::start_in(&sessions, options(port), &[]));
        sockets.push(timeout(PATIENCE, silent.accept()).await.unwrap().unwrap());
    }
    let start = || User::start_in(&sessions, options(server.port), &["right"]);
    let (mut next, mut last) = (start(), start());
    let pause = Duration::from_millis(500);
    assert!(timeout(pause, next.connected()).await.is_err());
    // One that is not in the background does not wait, and neither does one that
    // comes to the front.
    let mut shown = User::start_in(&sessions, fixture.options(server.port), &["right"]);
    assert_eq!(shown.connected().await, Ok(()));
    last.session.as_ref().unwrap().hurry();
    assert_eq!(last.connected().await, Ok(()));
    assert!(timeout(pause, next.connected()).await.is_err());
    stuck.pop();
    assert_eq!(next.connected().await, Ok(()));
    // It is connected, so it does not keep its turn.
    assert_eq!(start().connected().await, Ok(()));
}

#[tokio::test]
async fn open_questions_do_not_hold_up_other_sessions() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let sessions = Sessions::new(tokio::runtime::Handle::current());
    let options = Options {
        in_turn: true,
        ..fixture.options(server.port)
    };
    let mut asking = Vec::new();
    for _ in 0..5 {
        let user = User::start_in(&sessions, options.clone(), &[]);
        loop {
            match timeout(PATIENCE, user.events.recv()).await.unwrap() {
                // Kept, because without it there is no question any more.
                Ok(Event::Prompt(prompt)) => break asking.push((user, prompt)),
                Ok(_) => {}
                Err(_) => panic!("ended without a question"),
            }
        }
    }
    let mut next = User::start_in(&sessions, options, &["right"]);
    assert_eq!(next.connected().await, Ok(()));
}

/// Several panes to one server, each with its own size and connection.
#[tokio::test]
async fn many_sessions_end_without_leaving_anything() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let sessions = Sessions::new(tokio::runtime::Handle::current());
    let mut users = Vec::new();
    for columns in [80, 41, 133] {
        let mut options = fixture.options(server.port);
        options.size.columns = columns;
        let mut user = User::start_in(&sessions, options, &["right"]);
        user.connected().await.unwrap();
        user.until_output(&format!("pty xterm-256color {columns}x24"))
            .await;
        users.push(user);
    }
    assert_eq!(server.open.load(Ordering::SeqCst), 3);
    // One that is still asking for the password has to go as well.
    let asking = User::start_in(&sessions, fixture.options(server.port), &[]);
    loop {
        let event = asking.events.recv().await.unwrap();
        if let Event::Prompt(Prompt::HostKey(_, reply)) = event {
            reply.send(HostKeyChoice::AcceptOnce);
        } else if matches!(event, Event::Prompt(_)) {
            break;
        }
    }
    let waiting = timeout(Duration::from_millis(100), sessions.all_ended()).await;
    assert!(waiting.is_err(), "sessions are still open");

    drop((users, asking));
    timeout(PATIENCE, sessions.all_ended()).await.unwrap();
    timeout(PATIENCE, async {
        while server.open.load(Ordering::SeqCst) > 0 {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    })
    .await
    .expect("connection still open");
}

#[tokio::test]
async fn many_size_changes_are_thinned_out() {
    let server = TestServer::start(Setup::password("right")).await;
    let mut user = User::start(Fixture::new().options(server.port), &["right"]);
    user.connected().await.unwrap();
    for columns in 100..=200 {
        let size = TerminalSize { columns, rows: 30 };
        user.session.as_ref().unwrap().resize(size);
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    user.until_output("size 200x30").await;
    let output = String::from_utf8_lossy(&user.output);
    let messages = output.matches("size ").count();
    println!("{messages} size messages for 101 changes");
    // 101 changes in at least 0.5 s. On a slow machine it takes longer.
    assert!((2..=30).contains(&messages), "{messages} messages");
}

#[tokio::test(flavor = "multi_thread")]
async fn large_output_waits_for_a_slow_reader() {
    const TOTAL: usize = 24 * 1024 * 1024;
    let server = TestServer::start(Setup::password("right")).await;

    // Count what our side takes from the network. The test server is no
    // measure, because it queues output by itself.
    let proxy = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let options = Fixture::new().options(proxy.local_addr().unwrap().port());
    let taken = Arc::new(AtomicUsize::new(0));
    let (port, counter) = (server.port, taken.clone());
    tokio::spawn(async move {
        let (client, _) = proxy.accept().await.unwrap();
        let upstream = tokio::net::TcpStream::connect(("127.0.0.1", port))
            .await
            .unwrap();
        let (mut from_client, mut to_client) = client.into_split();
        let (mut from_server, mut to_server) = upstream.into_split();
        tokio::spawn(async move { tokio::io::copy(&mut from_client, &mut to_server).await });
        let mut buffer = vec![0; 64 * 1024];
        while let Ok(count @ 1..) = from_server.read(&mut buffer).await {
            to_client.write_all(&buffer[..count]).await.unwrap();
            counter.fetch_add(count, Ordering::SeqCst);
        }
    });

    let mut user = User::start(options, &["right"]);
    user.connected().await.unwrap();
    user.until_output("pty").await;
    user.output.clear();
    user.type_text(&format!("flood {TOTAL}\r"));

    // Nobody reads the events: the transfer must come to a halt.
    tokio::time::sleep(Duration::from_secs(3)).await;
    let before = taken.load(Ordering::SeqCst);
    println!("taken without a reader: {before} bytes");
    assert!(before > 256 * 1024, "the output never started");
    assert!(before < 4 * 1024 * 1024, "{before} bytes were taken");

    // From here on, everything arrives complete and in order.
    while user.output.len() < TOTAL {
        assert!(user.step().await.is_none());
    }
    assert_eq!(user.output.len(), TOTAL);
    assert!(
        user.output
            .iter()
            .enumerate()
            .all(|(i, b)| *b == server::flood_byte(i))
    );
}

#[tokio::test]
async fn asks_for_a_missing_user_name_together_with_the_password() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let mut options = fixture.options(server.port);
    options.target.user = None;
    // A bad name is asked for again before anything is sent.
    let secrets = ["a b", "right", "", "right", "tester", "wrong", "right"];
    let mut user = User::start(options, &secrets);
    assert_eq!(user.connected().await, Ok(()));
    assert_eq!(user.notes.len(), 4);
    assert_eq!(user.notes[0], None);
    assert!(user.notes[3].as_ref().unwrap().contains("Attempt 2"));
    assert_eq!(server.logins.load(Ordering::SeqCst), 2);
    assert_eq!(*server.user.lock().unwrap(), "tester");
    // Only the one that worked, so that it can be saved.
    assert_eq!(user.names, ["tester"]);
}

#[tokio::test]
async fn a_typed_password_answers_only_a_plain_password_question() {
    let fixture = Fixture::new();
    let start = async |questions, secrets: &[&'static str]| {
        let setup = Setup {
            questions: Some(questions),
            ..Setup::default()
        };
        let server = TestServer::start(setup).await;
        let mut options = fixture.options(server.port);
        options.target.user = None;
        let mut user = User::start(options, secrets);
        assert_eq!(user.connected().await, Ok(()));
        user.notes.len()
    };
    assert_eq!(start(("right", ""), &["tester", "right"]).await, 1);
    let secrets = ["tester", "right", "right", "123"];
    assert_eq!(start(("right", "123"), &secrets).await, 2);
}

// Logs

fn now() -> LocalTime {
    LocalTime {
        year: 2026,
        month: 3,
        day: 9,
        hour: 7,
        minute: 5,
        second: 1,
    }
}

impl Fixture {
    fn logged(&self, port: u16, logging: Logging) -> Options {
        let mut options = self.options(port);
        options.log = Some(log::Options {
            logging,
            root: self.path("logs"),
            settings: Default::default(),
            folders: vec!["A".into(), "B".into()],
            name: "web".into(),
            now,
        });
        options
    }

    /// The content of all logs, in the order of their names.
    fn logs(&self) -> Vec<Vec<u8>> {
        let Ok(folder) = std::fs::read_dir(self.path("logs/A/B")) else {
            return Vec::new();
        };
        let mut paths: Vec<_> = folder.map(|entry| entry.unwrap().path()).collect();
        // "web.log" before "web_2.log"
        paths.sort_by_key(|path| (path.as_os_str().len(), path.clone()));
        paths.iter().map(|p| std::fs::read(p).unwrap()).collect()
    }
}

#[tokio::test]
async fn logs_contain_everything_from_the_first_output_on() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    for logging in [Logging::Raw, Logging::Plain, Logging::Off] {
        // Changed while it is open, this must have no effect on the session.
        let mut options = fixture.logged(server.port, logging);
        let mut user = User::start(options.clone(), &["right"]);
        options.log.as_mut().unwrap().logging = Logging::Off;
        user.connected().await.unwrap();
        assert_eq!(user.logs, usize::from(logging != Logging::Off));
        user.type_text("\x1b[1mbold\x1b[0m\r\nabd\x08c");
        user.until_output("abd\x08c").await;
        user.type_text("\r");
        user.type_text("exit\r");
        user.end().await;
        assert!(user.log_problems.is_empty());
        let logs = fixture.logs();
        match logging {
            Logging::Raw => assert_eq!(logs, [user.output]),
            Logging::Plain => {
                let text = String::from_utf8(logs[1].clone()).unwrap();
                assert_eq!(text, "pty xterm-256color 80x24\nbold\nabc\n");
            }
            Logging::Off => assert_eq!(logs.len(), 2),
        }
    }
}

#[tokio::test]
async fn failed_logins_leave_no_log_and_passwords_are_not_in_logs() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let options = fixture.logged(server.port, Logging::Raw);
    let mut user = User::start(options.clone(), &["a", "b", "c"]);
    user.error().await;
    assert_eq!(fixture.logs().len(), 0);
    let mut user = User::start(options, &["right"]);
    user.connected().await.unwrap();
    user.until_output("pty").await;
    // Closing the pane must not lose the log.
    let shown = user.output.clone();
    user.session.take();
    while user.events.recv().await.is_ok() {}
    assert_eq!(fixture.logs(), std::slice::from_ref(&shown));
    assert!(!String::from_utf8_lossy(&shown).contains("right"));
}

#[tokio::test]
async fn a_sudden_disconnect_keeps_the_log() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let mut user = User::start(fixture.logged(server.port, Logging::Plain), &["right"]);
    user.connected().await.unwrap();
    user.type_text("last words");
    user.until_output("last words").await;
    user.type_text("\r");
    user.type_text("drop\r");
    user.error().await;
    let log = String::from_utf8(fixture.logs().remove(0)).unwrap();
    assert_eq!(log, "pty xterm-256color 80x24\nlast words\n");
}

#[tokio::test]
async fn without_a_log_file_the_session_goes_on() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    // A file where the folder should be.
    std::fs::write(fixture.path("logs"), "").unwrap();
    let mut user = User::start(fixture.logged(server.port, Logging::Raw), &["right"]);
    user.connected().await.unwrap();
    assert_eq!(user.logs, 0);
    assert_eq!(user.log_problems.len(), 1);
    user.type_text("still here");
    user.until_output("still here").await;
}

#[tokio::test(flavor = "multi_thread")]
async fn large_output_is_logged_completely() {
    const TOTAL: usize = 24 * 1024 * 1024;
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    for logging in [Logging::Raw, Logging::Plain] {
        let mut user = User::start(fixture.logged(server.port, logging), &["right"]);
        user.connected().await.unwrap();
        user.until_output("pty").await;
        user.type_text(&format!("flood {TOTAL}\r"));
        while user.output.len() < TOTAL {
            assert!(user.step().await.is_none());
        }
        user.type_text("exit\r");
        user.end().await;
        let mut log = fixture.logs().pop().unwrap();
        if logging == Logging::Plain {
            assert_eq!(log.pop(), Some(b'\n'));
            let start = log.iter().position(|b| *b == b'\n').unwrap() + 1;
            assert_eq!(log.len() - start, TOTAL);
            log.drain(..start);
            assert!(
                log.iter()
                    .enumerate()
                    .all(|(i, b)| *b == server::flood_byte(i))
            );
        } else {
            assert_eq!(log, user.output);
        }
    }
}

#[tokio::test]
async fn lines_reach_exactly_the_targets_in_order() {
    let server = TestServer::start(Setup::password("right")).await;
    let fixture = Fixture::new();
    let mut users = Vec::new();
    for _ in 0..4 {
        let mut user = User::start(fixture.options(server.port), &["right"]);
        user.connected().await.unwrap();
        users.push(user);
    }
    // The last one is disconnected, the one before is in another tab.
    users[3].type_text("exit\r");
    users[3].end().await;
    let candidates: Vec<_> = (0..4)
        .map(|pane| Candidate {
            pane,
            name: format!("host-{pane}"),
            in_tab: pane != 2,
            active: pane == 0,
            connected: pane != 3,
        })
        .collect();
    let targets = Choice::Tab.pick(&candidates);
    let lines = Lines::new("first\n\nsecond\nthird\n\n");
    for target in &targets.receiving {
        let user = &users[target.pane as usize];
        user.session.as_ref().unwrap().send(lines.bytes()).unwrap();
        // Shows that everything before has arrived. Without Enter, the test
        // server repeats what it has.
        user.type_text("<end>");
    }
    users[2].type_text("<end>");
    for user in &mut users[..3] {
        user.until_output("<end>").await;
    }
    let received = server.received.lock().unwrap().clone();
    let expected = "first\r\rsecond\rthird\r\r\r<end>";
    let mut received: Vec<_> = received
        .into_values()
        .map(|bytes| String::from_utf8(bytes).unwrap())
        .collect();
    received.sort();
    assert_eq!(received, ["<end>", "exit\r", expected, expected]);
    assert_eq!(targets.skipped[0].name, "host-3");
}

#[tokio::test]
async fn highlighting_changes_the_screen_but_not_the_log() {
    let mut setup = Setup::password("right");
    setup.greeting = Some("link down here\r\n\x1b[?1049hdown\r\n\x1b[?1049l\r\n");
    let server = TestServer::start(setup).await;
    let fixture = Fixture::new();
    let mut options = fixture.logged(server.port, Logging::Raw);
    let set = HighlightSet::cisco_ios_xe().compile().unwrap();
    options.highlighter = Some(Arc::new(set));
    let mut user = User::start(options, &["right"]);
    user.connected().await.unwrap();
    // Alone, the start of a word is shown after a short time.
    user.until_output("\x1b[?1049l\r\n").await;
    user.type_text("half");
    user.until_output("half").await;
    let shown = String::from_utf8(user.output.clone()).unwrap();
    assert!(
        shown.contains("link \x1b[31mdown\x1b[39m here\r\n"),
        "{shown:?}"
    );
    assert!(
        shown.contains("\x1b[?1049hdown\r\n\x1b[?1049l"),
        "{shown:?}"
    );

    // Another set applies to what follows.
    user.session.as_ref().unwrap().highlight(None);
    user.output.clear();
    user.type_text("\ndown \n");
    user.until_output("down \n").await;
    assert_eq!(user.output, b"\ndown \n");
    // Ends the line for the server. Its answer to the new size shows that it got it.
    user.type_text("\r");
    user.session.as_ref().unwrap().resize(TerminalSize {
        columns: 90,
        rows: 24,
    });
    user.until_output("size 90x24").await;
    user.type_text("exit\r");
    user.end().await;
    let log = String::from_utf8(fixture.logs().remove(0)).unwrap();
    assert!(!log.contains("[31m"), "{log:?}");
    assert!(log.contains("link down here\r\n\x1b[?1049hdown"), "{log:?}");
}
