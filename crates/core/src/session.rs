//! One SSH session: connect, check the host key, log in, run a shell.
//!
//! A session runs on the Tokio runtime and talks to the window over bounded
//! channels. When the window reads slowly, the channel fills up, russh stops
//! handing out receive window, and the server has to wait.

mod client;
mod error;
mod login;
mod prompt;

use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use async_channel::{Receiver, Sender};
use russh::client::Handle;
use russh::{Channel, ChannelMsg, ChannelReadHalf, ChannelWriteHalf, Disconnect, Pty};
use secrecy::SecretString;
use tokio::net::TcpStream;
use tokio::sync::watch;
use tokio::time::{Instant, sleep, timeout};

use crate::address::Target;
use crate::known_hosts::KnownHosts;
use crate::log::{self, Log};
use crate::vault::{Credential, Secret};
use client::Client;
pub use error::SessionError;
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
    pub known_hosts: KnownHosts,
    /// Where to write the output, if it is logged.
    pub log: Option<log::Options>,
    pub size: TerminalSize,
    pub connect_timeout: Duration,
    pub keepalive_interval: Duration,
}

impl Options {
    pub fn new(target: Target, known_hosts: KnownHosts, size: TerminalSize) -> Self {
        Self {
            target,
            key_file: None,
            saved: None,
            known_hosts,
            log: None,
            size,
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
    Failed(SessionError),
}

/// What the window gets to know. No `Debug`: output and prompts are private.
pub enum Event {
    Connecting,
    WaitingForUser,
    Connected,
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
}

impl Sessions {
    pub fn new(runtime: tokio::runtime::Handle) -> Self {
        Self {
            runtime,
            busy: Arc::new(watch::Sender::new(0)),
        }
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
    _alive: Sender<()>,
}

impl Session {
    /// Starts connecting. Events arrive on the returned channel.
    pub fn start(sessions: &Sessions, mut options: Options) -> (Self, Receiver<Event>) {
        let (events, event_receiver) = async_channel::bounded(EVENT_BUFFER);
        let (input, input_receiver) = async_channel::bounded(INPUT_BUFFER);
        let (resize, resize_receiver) = async_channel::bounded(1);
        let (alive, closed) = async_channel::bounded(1);
        let context = Context {
            log: Arc::new(Log::new(options.log.take(), options.size.columns)),
            events,
            closed: Closed(closed),
            waiting: Arc::new(AtomicBool::new(false)),
        };
        let busy = Busy::new(sessions);
        sessions.runtime.spawn(async move {
            let _busy = busy;
            // Taken out, so that it is gone after the login.
            let saved = options.saved.take();
            let end = match run(&options, saved, &context, input_receiver, resize_receiver).await {
                Ok(end) => end,
                Err(error) => End::Failed(error),
            };
            context.log.finish().await;
            tracing::info!("session ended");
            context.emit(Event::Disconnected(end)).await;
        });
        (
            Self {
                input,
                resize,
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

    /// Reports a new terminal size. Only the latest size counts.
    pub fn resize(&self, size: TerminalSize) {
        let _ = self.resize.force_send(size);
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
}

#[derive(Clone)]
struct Context {
    log: Arc<Log>,
    events: Sender<Event>,
    closed: Closed,
    /// A dialog is open, so the connect timeout is paused.
    waiting: Arc<AtomicBool>,
}

impl Context {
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
            self.emit(Event::Output(piece.to_vec())).await;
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
    options: &Options,
    saved: Option<Saved>,
    context: &Context,
    input: Receiver<Vec<u8>>,
    resize: Receiver<TerminalSize>,
) -> Result<End, SessionError> {
    context.emit(Event::Connecting).await;
    let mut connection: Option<Handle<Client>> = None;
    let result = tokio::select! {
        result = work(options, saved, context, &mut connection, input, resize) => result,
        () = context.closed.wait() => Err(SessionError::Cancelled),
    };
    if let Some(connection) = connection {
        let goodbye = connection.disconnect(Disconnect::ByApplication, "", "");
        let _ = timeout(Duration::from_secs(1), goodbye).await;
    }
    result
}

async fn work(
    options: &Options,
    saved: Option<Saved>,
    context: &Context,
    connection: &mut Option<Handle<Client>>,
    input: Receiver<Vec<u8>>,
    resize: Receiver<TerminalSize>,
) -> Result<End, SessionError> {
    // Read the key first: a wrong path should not need a connection to show.
    let key = match &options.key_file {
        Some(path) => Some(login::KeyFile::read(path).await?),
        None => None,
    };

    let ended = client::EndReason::default();
    let connect = async {
        let stream = open_stream(&options.target).await?;
        client::connect(stream, options, context.clone(), ended.clone()).await
    };
    let handle = connection.insert(context.limit(options.connect_timeout, connect).await?);

    if let Err(error) = login::login(handle, options, key, saved, context).await {
        // The reason sent by the server says more than "connection closed".
        return Err(match error {
            SessionError::ConnectionLost => ended
                .wait()
                .await
                .unwrap_or(SessionError::ClosedDuringLogin),
            other => other,
        });
    }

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
    let (mut reader, writer) = context.limit(options.connect_timeout, shell).await?;
    // Drop what was typed so far. It may be a password that was meant for a
    // dialog, and must not end up in the shell and its history.
    while input.try_recv().is_ok() {}
    context.emit(Event::Connected).await;
    tracing::info!("session connected");

    let end = tokio::select! {
        end = read_output(&mut reader, context) => end,
        () = send_input(&writer, &input) => None,
        () = send_sizes(&writer, &resize, &context.log) => None,
    };
    match end {
        Some(end) => Ok(end),
        None => Err(ended.wait().await.unwrap_or(SessionError::ConnectionLost)),
    }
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
    loop {
        match reader.wait().await {
            Some(ChannelMsg::Data { data } | ChannelMsg::ExtendedData { data, .. }) => {
                context.output(&data).await;
            }
            Some(ChannelMsg::ExitStatus {
                exit_status: status,
            }) => {
                exit_status = Some(status);
                finished = true;
            }
            Some(ChannelMsg::ExitSignal { .. } | ChannelMsg::Eof) => finished = true,
            Some(ChannelMsg::Close) => return Some(End::Finished { exit_status }),
            Some(_) => {}
            None if finished => return Some(End::Finished { exit_status }),
            None => return None,
        }
    }
}

async fn send_input(writer: &ChannelWriteHalf<russh::client::Msg>, input: &Receiver<Vec<u8>>) {
    while let Ok(bytes) = input.recv().await {
        if writer.data_bytes(bytes).await.is_err() {
            break;
        }
    }
    // The reader notices the end of the connection and knows the reason.
    std::future::pending().await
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
