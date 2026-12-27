//! One SSH session: connect, check the host key, log in, run a shell.
//!
//! A session runs on the Tokio runtime and talks to the window over bounded
//! channels. When the window reads slowly, the channel fills up, russh stops
//! handing out receive window, and the server has to wait.

mod agent;
mod client;
mod error;
mod jump;
mod login;
mod prompt;

use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use russh::client::Handle;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Pty};
use secrecy::SecretString;
use tokio::net::TcpStream;
use tokio::sync::{Notify, OwnedSemaphorePermit, Semaphore, watch};
use tokio::time::{Instant, sleep, sleep_until};
use zeroize::Zeroizing;

use crate::address::Target;
use crate::algorithms::Algorithms;
use crate::highlight::Highlighter;
use crate::known_hosts::KnownHosts;
use crate::log::{self, Log};
use crate::paint::{HOLD, Painter};
use crate::vault::{Credential, Secret};
pub use agent::{AgentKey, AgentLogin};
use client::{Client, Speaker};
pub use error::SessionError;
pub use jump::{Hop, JumpLogin};
use jump::{Jumps, Lease};
pub use prompt::{HostKeyChoice, HostKeyProblem, HostKeyPrompt, Prompt, Question, SecretKind};

const EVENT_BUFFER: usize = 32;
/// Largest piece of output in one event. russh joins waiting packets into
/// pieces as large as the receive window, so without this limit the event
/// buffer would hold 32 MB instead of 512 KB.
const OUTPUT_PIECE: usize = 16 * 1024;
/// Pieces of input: a key press or a whole paste.
const INPUT_BUFFER: usize = 1024;
/// How much the server may send before we have read it.
const RECEIVE_WINDOW: u32 = 1024 * 1024;
/// Shortest time between two size messages, for example while a divider is
/// dragged.
const SIZE_PAUSE: Duration = Duration::from_millis(100);
const LOGIN_REPLY_TIMEOUT: Duration = Duration::from_secs(120);
/// The shell counts as ready when it is silent for this long after its first
/// output.
const SILENCE: Duration = Duration::from_millis(500);
/// Or after this time in any case.
const READY_AFTER: Duration = Duration::from_secs(5);
/// How many sessions that wait for their turn connect at the same time.
/// Servers and jump hosts may refuse too many new connections.
const TURNS: usize = 5;
/// A question that is open for longer than this is one for the user. The next
/// session gets its turn meanwhile.
const ANSWERED_BY_ITSELF: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TerminalSize {
    pub columns: u32,
    pub rows: u32,
}

#[derive(Debug, Clone)]
pub struct Options {
    pub target: Target,
    /// Private key to log in with. Only this file is used, there is no search
    /// for keys in the usual places.
    pub key_file: Option<PathBuf>,
    /// Password or passphrase from the vault, tried once before asking.
    pub saved: Option<Saved>,
    /// Log in with a key from the SSH agent.
    pub agent: Option<AgentLogin>,
    /// Hosts to go through, starting with the first one to connect to.
    pub jumps: Vec<Hop>,
    /// What to offer to the host itself. Each jump host has its own.
    pub algorithms: Algorithms,
    /// Lines to send once the shell is ready.
    pub commands: Vec<String>,
    pub known_hosts: KnownHosts,
    /// Where to write the output, if it is logged.
    pub log: Option<log::Options>,
    /// Which words to colour. Only what is shown changes, not the log.
    pub highlighter: Option<Arc<Highlighter>>,
    pub size: TerminalSize,
    /// Nobody is looking at this session yet, so it connects when it is its
    /// turn, or after [`Session::hurry`].
    pub in_turn: bool,
    pub connect_timeout: Duration,
    pub keepalive_interval: Duration,
}

impl Options {
    pub fn new(target: Target, known_hosts: KnownHosts, size: TerminalSize) -> Self {
        Self {
            target,
            key_file: None,
            saved: None,
            agent: None,
            jumps: Vec::new(),
            algorithms: Algorithms::default(),
            commands: Vec::new(),
            known_hosts,
            log: None,
            highlighter: None,
            size,
            in_turn: false,
            connect_timeout: Duration::from_secs(15),
            keepalive_interval: Duration::from_secs(30),
        }
    }
}

/// A secret that does not have to be asked for.
#[derive(Debug, Clone)]
pub enum Saved {
    Password(SecretString),
    Passphrase(SecretString),
}

impl Options {
    /// Logs in with a credential from the vault.
    pub fn use_credential(&mut self, credential: &Credential) {
        self.target.user = Some(credential.user.clone());
        self.agent = None;
        match &credential.secret {
            Secret::Password(password) => {
                self.key_file = None;
                self.saved = Some(Saved::Password(password.clone()));
            }
            Secret::KeyFile { path, passphrase } => {
                self.key_file = Some(path.into());
                self.saved = passphrase.clone().map(Saved::Passphrase);
            }
        }
    }
}

/// How a session ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum End {
    /// The shell ended, for example after `exit`.
    Finished {
        exit_status: Option<u32>,
    },
    /// The shell was stopped by a signal, for example when the server shuts down.
    Killed,
    Failed(SessionError),
}

/// How soon after the last input the end counts as wanted by the user. Without
/// this, a pane would disappear when a device logs out an idle user, or when a
/// server refuses the user with a message right after the login.
const LEFT_BY_USER: Duration = Duration::from_secs(30);

impl End {
    /// Whether the pane can close, because the user left and nothing in it has to
    /// be read. `since_input` is the time since something was typed or sent.
    pub fn closes_pane(&self, since_input: Option<Duration>, log_is_complete: bool) -> bool {
        // Any status: a shell returns that of its last command.
        matches!(self, Self::Finished { .. })
            && log_is_complete
            && since_input.is_some_and(|time| time <= LEFT_BY_USER)
    }
}

/// What the window gets to know. No `Debug`: output and prompts are private.
pub enum Event {
    Connecting,
    WaitingForUser,
    /// The server accepted the login of this user, whose name may have been typed.
    LoggedIn {
        user: String,
    },
    Connected,
    /// The shell has printed its greeting and first prompt, and what the commands
    /// after login gave at once. Comes once, after [`Event::Connected`].
    Started,
    /// Bytes for the terminal.
    Output(Vec<u8>),
    Prompt(Prompt),
    /// A log is being written from here on.
    LogStarted,
    /// The log could not be written, with the reason. The session goes on.
    LogFailed(String),
    /// Something the user should know although the session goes on.
    Notice(String),
    /// Always the last event.
    Disconnected(End),
}

#[derive(Debug, thiserror::Error)]
#[error("The server does not accept more input at the moment.")]
pub struct InputRefused;

/// Starts sessions and knows how many are still busy, including those that are
/// closing their connection.
#[derive(Clone)]
pub struct Sessions {
    runtime: tokio::runtime::Handle,
    busy: Arc<watch::Sender<usize>>,
    jumps: Arc<Jumps>,
    turns: Arc<Semaphore>,
}

impl Sessions {
    pub fn new(runtime: tokio::runtime::Handle) -> Self {
        Self::with_jump_pause(runtime, jump::PAUSE)
    }

    /// `pause` is how long a connection to a jump host stays open without a
    /// session.
    pub fn with_jump_pause(runtime: tokio::runtime::Handle, pause: Duration) -> Self {
        Self {
            runtime,
            jumps: Arc::new(Jumps::new(pause)),
            busy: Arc::new(watch::Sender::new(0)),
            turns: Arc::new(Semaphore::new(TURNS)),
        }
    }

    /// From now on, connections to jump hosts close with their last session.
    pub fn quit(&self) {
        self.jumps.quit();
    }

    /// The keys that the SSH agent offers.
    pub async fn agent_keys(&self, socket: Option<PathBuf>) -> Result<Vec<AgentKey>, SessionError> {
        self.runtime
            .spawn(agent::list_keys(socket))
            .await
            .unwrap_or(Err(SessionError::AgentFailed))
    }

    /// Resolves once no session has a connection or a task left.
    pub async fn all_ended(&self) {
        // Fails only without a sender, and we hold one.
        let _ = self.busy.subscribe().wait_for(|busy| *busy == 0).await;
    }
}

/// Counts a session until its task is gone, however it ends.
struct Busy(Arc<watch::Sender<usize>>);

impl Busy {
    fn new(sessions: &Sessions) -> Self {
        sessions.busy.send_modify(|busy| *busy += 1);
        Self(sessions.busy.clone())
    }
}

impl Drop for Busy {
    fn drop(&mut self) {
        self.0.send_modify(|busy| *busy -= 1);
    }
}

/// Controls a running session. Dropping it closes the connection.
pub struct Session {
    input: Sender<Vec<u8>>,
    resize: Sender<TerminalSize>,
    highlighter: watch::Sender<Option<Arc<Highlighter>>>,
    hurry: Arc<Notify>,
    _alive: Sender<()>,
}

impl Session {
    /// Starts connecting. Events arrive on the returned channel.
    pub fn start(sessions: &Sessions, mut options: Options) -> (Self, Receiver<Event>) {
        let (events, event_receiver) = async_channel::bounded(EVENT_BUFFER);
        let (input, input_receiver) = async_channel::bounded(INPUT_BUFFER);
        let (resize, resize_receiver) = async_channel::bounded(1);
        let (alive, closed) = async_channel::bounded(1);
        let highlighter = watch::Sender::new(options.highlighter.take());
        let context = Context {
            screen: Arc::new(Mutex::new(Screen::new(highlighter.subscribe()))),
            log: Arc::new(Log::new(options.log.take(), options.size.columns)),
            events,
            closed: Closed(closed),
            waiting: Arc::new(AtomicBool::new(false)),
            hop: options
                .jumps
                .last()
                .map(|jump| format!("Behind the jump host “{}”", jump.name)),
            last_output: Arc::new(watch::Sender::new(None)),
            turn: Arc::default(),
        };
        let hurry = Arc::<Notify>::default();
        let hurried = hurry.clone();
        let busy = Busy::new(sessions);
        let shared = sessions.clone();
        sessions.runtime.spawn(async move {
            let _busy = busy;
            // Taken out, so that it is gone after the login.
            let saved = options.saved.take();
            let run = run(
                &shared,
                &options,
                saved,
                &context,
                &hurried,
                input_receiver,
                resize_receiver,
            );
            let end = match run.await {
                Ok(end) => end,
                Err(error) => End::Failed(error),
            };
            context.end_turn();
            context.log.finish().await;
            context.show(Painter::finish).await;
            tracing::info!("session ended");
            context.emit(Event::Disconnected(end)).await;
        });
        (
            Self {
                input,
                resize,
                highlighter,
                hurry,
                _alive: alive,
            },
            event_receiver,
        )
    }

    /// Queues bytes for the server. Never blocks.
    pub fn send(&self, bytes: Vec<u8>) -> Result<(), InputRefused> {
        match self.input.try_send(bytes) {
            Err(async_channel::TrySendError::Full(_)) => Err(InputRefused),
            // A closed session reports its end as an event.
            Ok(()) | Err(async_channel::TrySendError::Closed(_)) => Ok(()),
        }
    }

    /// Connects now, if the session still waits for its turn.
    pub fn hurry(&self) {
        self.hurry.notify_one();
    }

    /// Reports a new terminal size. Only the latest size counts.
    pub fn resize(&self, size: TerminalSize) {
        let _ = self.resize.force_send(size);
    }

    /// Colours other words in what arrives from now on.
    pub fn highlight(&self, highlighter: Option<Arc<Highlighter>>) {
        self.highlighter.send_replace(highlighter);
    }
}

/// Resolves once the [`Session`] was dropped.
#[derive(Clone)]
struct Closed(Receiver<()>);

impl Closed {
    async fn wait(&self) {
        // Nothing is ever sent, so this returns when the sender is gone.
        let _ = self.0.recv().await;
    }

    fn is_closed(&self) -> bool {
        self.0.is_closed()
    }
}

/// Colours the output on its way to the window.
struct Screen {
    painter: Painter,
    highlighter: watch::Receiver<Option<Arc<Highlighter>>>,
}

impl Screen {
    fn new(mut highlighter: watch::Receiver<Option<Arc<Highlighter>>>) -> Self {
        highlighter.mark_changed();
        Self {
            painter: Painter::new(),
            highlighter,
        }
    }

    fn paint(&mut self, bytes: &[u8]) -> Vec<u8> {
        let mut out = Vec::new();
        // An error means that the session is being closed.
        if self.highlighter.has_changed().unwrap_or_default() {
            let highlighter = self.highlighter.borrow_and_update().clone();
            out = self.painter.set(highlighter);
        }
        out.extend(self.painter.paint(bytes));
        out
    }
}

#[derive(Clone)]
struct Context {
    screen: Arc<Mutex<Screen>>,
    log: Arc<Log>,
    events: Sender<Event>,
    closed: Closed,
    /// A dialog is open, so the connect timeout is paused.
    waiting: Arc<AtomicBool>,
    /// Which host on the way is asking, if there are jump hosts.
    hop: Option<String>,
    last_output: Arc<watch::Sender<Option<Instant>>>,
    /// Held while connecting, by sessions that had to wait for their turn.
    turn: Arc<Mutex<Option<OwnedSemaphorePermit>>>,
}

impl Context {
    fn asking(&self, hop: String) -> Self {
        Self {
            hop: Some(hop),
            ..self.clone()
        }
    }

    async fn wait_for_turn(&self, turns: &Arc<Semaphore>, hurry: &Notify) {
        let turn = tokio::select! {
            // Fails only if the semaphore was closed, which never happens.
            turn = turns.clone().acquire_owned() => turn.ok(),
            () = hurry.notified() => None,
        };
        *self.turn.lock().unwrap_or_else(PoisonError::into_inner) = turn;
    }

    /// Lets the next session connect.
    fn end_turn(&self) {
        let mut turn = self.turn.lock().unwrap_or_else(PoisonError::into_inner);
        turn.take();
    }

    /// Resolves once the shell seems to wait for input.
    async fn ready(&self) {
        let silence = async {
            let mut last_output = self.last_output.subscribe();
            loop {
                // Fails only without a sender, and we hold one.
                let last = last_output.wait_for(Option::is_some).await;
                let Some(last) = last.ok().and_then(|last| *last) else {
                    return;
                };
                sleep_until(last + SILENCE).await;
                if *self.last_output.borrow() == Some(last) {
                    return;
                }
            }
        };
        tokio::select! {
            () = silence => {}
            () = sleep(READY_AFTER) => {}
        }
    }

    async fn emit(&self, event: Event) {
        tokio::select! {
            _ = self.events.send(event) => {}
            () = self.closed.wait() => {}
        }
    }

    /// Everything that comes from the server goes through here.
    async fn output(&self, data: &[u8]) {
        for piece in data.chunks(OUTPUT_PIECE) {
            // First into the log, so that nothing is shown and then missing.
            tokio::select! {
                () = self.log.write(piece) => {}
                () = self.closed.wait() => {}
            }
            let shown = self.screen().paint(piece);
            self.emit_output(shown).await;
        }
        self.last_output.send_replace(Some(Instant::now()));
    }

    fn screen(&self) -> std::sync::MutexGuard<'_, Screen> {
        self.screen.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Shows what the painter has kept back.
    async fn show(&self, what: fn(&mut Painter) -> Vec<u8>) {
        let shown = what(&mut self.screen().painter);
        self.emit_output(shown).await;
    }

    async fn emit_output(&self, bytes: Vec<u8>) {
        if !bytes.is_empty() {
            self.emit(Event::Output(bytes)).await;
        }
    }

    /// Asks the user. `None` means cancelled.
    async fn ask<T>(&self, make: impl FnOnce(prompt::Reply<T>) -> Prompt) -> Option<T> {
        let (reply, answer) = prompt::reply();
        self.waiting.store(true, Ordering::Relaxed);
        self.emit(Event::WaitingForUser).await;
        self.emit(Event::Prompt(make(reply))).await;
        let answer = tokio::select! {
            answer = answer => answer.ok(),
            () = self.closed.wait() => None,
            () = async {
                sleep(ANSWERED_BY_ITSELF).await;
                self.end_turn();
                std::future::pending().await
            } => None,
        };
        self.waiting.store(false, Ordering::Relaxed);
        self.emit(Event::Connecting).await;
        answer
    }

    /// Limits a step of the connection, without the time spent in dialogs.
    async fn limit<T>(
        &self,
        limit: Duration,
        step: impl Future<Output = Result<T, SessionError>>,
    ) -> Result<T, SessionError> {
        tokio::pin!(step);
        let mut used = Duration::ZERO;
        let mut last = Instant::now();
        loop {
            tokio::select! {
                result = &mut step => return result,
                () = sleep(Duration::from_millis(50)) => {
                    if !self.waiting.load(Ordering::Relaxed) {
                        used += last.elapsed();
                    }
                    last = Instant::now();
                    if used >= limit {
                        return Err(SessionError::Timeout { seconds: limit.as_secs() });
                    }
                }
            }
        }
    }
}

async fn run(
    sessions: &Sessions,
    options: &Options,
    saved: Option<Saved>,
    context: &Context,
    hurry: &Notify,
    input: Receiver<Vec<u8>>,
    resize: Receiver<TerminalSize>,
) -> Result<End, SessionError> {
    context.emit(Event::Connecting).await;
    let mut connection: Option<Handle<Client>> = None;
    let mut leases = Vec::new();
    let result = tokio::select! {
        result = async {
            if options.in_turn {
                context.wait_for_turn(&sessions.turns, hurry).await;
            }
            jump::open_all(sessions, options, context, &mut leases).await?;
            work(options, saved, context, &mut connection, &leases, input, resize).await
        } => result,
        () = context.closed.wait() => Err(SessionError::Cancelled),
    };
    if let Some(connection) = connection {
        jump::disconnect(&connection).await;
    }
    // Not before, because this connection goes through them.
    drop(leases);
    result
}

async fn work(
    options: &Options,
    saved: Option<Saved>,
    context: &Context,
    connection: &mut Option<Handle<Client>>,
    leases: &[Lease],
    input: Receiver<Vec<u8>>,
    resize: Receiver<TerminalSize>,
) -> Result<End, SessionError> {
    let ended = client::EndReason::default();
    // With jump hosts it is not obvious which connection has failed.
    let failed = async |error: SessionError| {
        let error = jump::explain(leases, error).await;
        match leases.last() {
            Some(lease) if !matches!(error, SessionError::NotForwarded { .. }) => error.at(
                &format!("{} behind “{}”", options.target.address(), lease.name()),
            ),
            _ => error,
        }
    };
    let handle = match open_target(options, saved, context, connection, leases, &ended).await {
        Ok(handle) => handle,
        Err(error) => return Err(failed(error).await),
    };

    let events = context.events.clone();
    match context
        .log
        .start(move |e| drop(events.send_blocking(Event::LogFailed(e))))
        .await
    {
        Some(Ok(())) => context.emit(Event::LogStarted).await,
        Some(Err(reason)) => context.emit(Event::LogFailed(reason)).await,
        None => {}
    }
    let shell = open_shell(handle, options, context, &resize);
    let (mut reader, writer) = match context.limit(options.connect_timeout, shell).await {
        Ok(shell) => shell,
        Err(error) => return Err(failed(error).await),
    };
    // Drop what was typed so far. It may be a password that was meant for a
    // dialog, and must not end up in the shell and its history.
    while input.try_recv().is_ok() {}
    context.end_turn();
    context.emit(Event::Connected).await;
    tracing::info!("session connected");

    let end = tokio::select! {
        end = read_output(&mut reader, context) => end,
        () = send_input(&writer, &input, &options.commands, context) => None,
        () = send_sizes(&writer, &resize, &context.log) => None,
    };
    match end {
        Some(end) => Ok(end),
        None => {
            let error = ended.wait().await.unwrap_or(SessionError::ConnectionLost);
            Err(jump::explain(leases, error).await)
        }
    }
}

/// Connects to the host of the session itself and logs in.
async fn open_target<'a>(
    options: &Options,
    saved: Option<Saved>,
    context: &Context,
    connection: &'a mut Option<Handle<Client>>,
    leases: &[Lease],
    ended: &client::EndReason,
) -> Result<&'a mut Handle<Client>, SessionError> {
    let auth = login::Auth::new(options.key_file.as_deref(), saved, options.agent.as_ref()).await?;
    let connect = async {
        let host = client::Host {
            target: &options.target,
            algorithms: &options.algorithms,
            options,
            speaker: Speaker::new(context.clone()),
            ended: ended.clone(),
        };
        match leases.last() {
            Some(lease) => client::connect(lease.open(&options.target).await?, host).await,
            None => client::connect(open_stream(&options.target).await?, host).await,
        }
    };
    let (handle, _) = context.limit(options.connect_timeout, connect).await?;
    let handle = connection.insert(handle);
    let target = options.target.clone();
    let user = login::login(handle, target, auth, &options.algorithms, ended, context).await?;
    context.emit(Event::LoggedIn { user }).await;
    Ok(handle)
}

async fn open_stream(target: &Target) -> Result<TcpStream, SessionError> {
    let addresses = tokio::net::lookup_host((target.host.as_str(), target.port))
        .await
        .map_err(|_| SessionError::NameNotFound {
            host: target.host.clone(),
        })?;
    let mut last_error = None;
    for address in addresses {
        match TcpStream::connect(address).await {
            Ok(stream) => {
                // Without this, single key presses can be delayed.
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Err(error) => last_error = Some(error),
        }
    }
    Err(match last_error {
        Some(error) => SessionError::unreachable(target, &error),
        None => SessionError::NameNotFound {
            host: target.host.clone(),
        },
    })
}

async fn open_shell(
    handle: &Handle<Client>,
    options: &Options,
    context: &Context,
    resize: &Receiver<TerminalSize>,
) -> Result<(ChannelReadHalf, ChannelWriteHalf<russh::client::Msg>), SessionError> {
    let mut channel = handle.channel_open_session().await?;
    // The window may have changed while the login was running.
    let size = resize.try_recv().unwrap_or(options.size);
    context.log.set_width(size.columns);
    let modes = [(Pty::IUTF8, 1)];
    channel
        .request_pty(
            true,
            "xterm-256color",
            size.columns,
            size.rows,
            0,
            0,
            &modes,
        )
        .await?;
    wait_for_reply(&mut channel, context, SessionError::NoTerminal).await?;
    // What came so far is not from the shell.
    context.last_output.send_replace(None);
    channel.request_shell(true).await?;
    wait_for_reply(&mut channel, context, SessionError::NoShell).await?;
    Ok(channel.split())
}

async fn wait_for_reply(
    channel: &mut Channel<russh::client::Msg>,
    context: &Context,
    refused: SessionError,
) -> Result<(), SessionError> {
    loop {
        match channel.wait().await {
            Some(ChannelMsg::Success) => return Ok(()),
            Some(ChannelMsg::Failure | ChannelMsg::Close) => return Err(refused),
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                context.output(&data).await;
            }
            Some(_) => {}
            None => return Err(SessionError::ConnectionLost),
        }
    }
}

/// Returns `None` if the connection was lost.
async fn read_output(reader: &mut ChannelReadHalf, context: &Context) -> Option<End> {
    let mut exit_status = None;
    let mut finished = false;
    let mut killed = false;
    let end = |killed, exit_status| match killed {
        true => End::Killed,
        false => End::Finished { exit_status },
    };
    // Until when the start of a word may be held back.
    let mut hold = None;
    loop {
        hold = match hold {
            _ if !context.screen().painter.is_holding() => None,
            None => Some(Instant::now() + HOLD),
            hold => hold,
        };
        let message = tokio::select! {
            message = reader.wait() => message,
            () = sleep_until(hold.unwrap_or_else(Instant::now)), if hold.is_some() => {
                context.show(Painter::release).await;
                continue;
            }
        };
        match message {
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                context.output(&data).await;
            }
            Some(ChannelMsg::ExitStatus {
                exit_status: status,
            }) => {
                exit_status = Some(status);
                finished = true;
            }
            Some(ChannelMsg::ExitSignal { .. }) => {
                killed = true;
                finished = true;
            }
            Some(ChannelMsg::Eof) => finished = true,
            Some(ChannelMsg::Close) => return Some(end(killed, exit_status)),
            Some(_) => {}
            None if finished => return Some(end(killed, exit_status)),
            None => return None,
        }
    }
}

async fn send_input(
    writer: &ChannelWriteHalf<russh::client::Msg>,
    input: &Receiver<Vec<u8>>,
    commands: &[String],
    context: &Context,
) {
    if !commands.is_empty() {
        // What is typed meanwhile must not end up in the middle of a command.
        // The terminal still has to answer, because some shells wait for that.
        let mut typed = Vec::new();
        let ready = context.ready();
        tokio::pin!(ready);
        loop {
            tokio::select! {
                () = &mut ready => break,
                Ok(bytes) = input.recv(), if typed.len() < INPUT_BUFFER => {
                    if !is_answer(&bytes) {
                        typed.push(Zeroizing::new(bytes));
                    } else if writer.data_bytes(bytes).await.is_err() {
                        break;
                    }
                }
            }
        }
        // From here on, silence means that the commands are done as well.
        context.last_output.send_replace(None);
        for line in commands {
            if writer.data_bytes(format!("{line}\r")).await.is_err() {
                break;
            }
        }
        for bytes in typed {
            if writer.data_bytes(bytes.to_vec()).await.is_err() {
                break;
            }
        }
    }
    let forward = async {
        while let Ok(bytes) = input.recv().await {
            if writer.data_bytes(bytes).await.is_err() {
                break;
            }
        }
    };
    let start = async {
        context.ready().await;
        context.emit(Event::Started).await;
    };
    tokio::join!(forward, start);
    // The reader notices the end of the connection and knows the reason.
    std::future::pending().await
}

/// Whether this is what a terminal says when it is asked about itself, for
/// example where the cursor is. No key looks like that.
pub fn is_answer(bytes: &[u8]) -> bool {
    match bytes {
        [0x1b, b'P' | b']', ..] => bytes.len() > 2,
        [0x1b, b'[', rest @ .., last] => {
            matches!(last, b'R' | b'c' | b'n' | b'y')
                && rest.iter().any(u8::is_ascii_digit)
                // F3 together with Shift, Alt or Ctrl.
                && !(*last == b'R' && matches!(rest, [b'1', b';', b'2'..=b'8']))
        }
        _ => false,
    }
}

async fn send_sizes(
    writer: &ChannelWriteHalf<russh::client::Msg>,
    resize: &Receiver<TerminalSize>,
    log: &Log,
) {
    while let Ok(size) = resize.recv().await {
        log.set_width(size.columns);
        if writer
            .window_change(size.columns, size.rows, 0, 0)
            .await
            .is_err()
        {
            break;
        }
        // Newer sizes replace each other in the channel meanwhile, so the
        // last one always arrives.
        sleep(SIZE_PAUSE).await;
    }
    std::future::pending().await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_pane_closes_only_if_the_user_left() {
        let seconds = |seconds| Some(Duration::from_secs(seconds));
        for exit_status in [None, Some(0), Some(130)] {
            let end = End::Finished { exit_status };
            assert!(end.closes_pane(seconds(0), true));
            assert!(end.closes_pane(seconds(30), true));
            assert!(!end.closes_pane(seconds(31), true));
            assert!(!end.closes_pane(None, true));
            assert!(!end.closes_pane(seconds(0), false));
        }
        for end in [End::Killed, End::Failed(SessionError::ConnectionLost)] {
            assert!(!end.closes_pane(seconds(0), true));
        }
    }

    #[test]
    fn tells_answers_of_the_terminal_from_keys() {
        for answer in [
            "\x1b[12;40R",
            "\x1b[?65;1;9c",
            "\x1b[0n",
            "\x1bP1$r0m\x1b\\",
        ] {
            assert!(is_answer(answer.as_bytes()), "{answer:?}");
        }
        for key in [
            "a",
            "R",
            "\x1b",
            "\x1b[A",
            "\x1bOP",
            "\x1b[1;5C",
            "\x1b[1;2R",
            "\x1b[3~",
        ] {
            assert!(!is_answer(key.as_bytes()), "{key:?}");
        }
    }
}
