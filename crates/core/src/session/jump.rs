//! Connections to jump hosts, which are shared by all sessions that need them.
//!
//! The first session that needs a jump host connects and logs in, and asks the
//! user if necessary. Others that come meanwhile wait for the result. A
//! connection stays for a while after its last session.

use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use russh::client::Handle;
use russh::{ChannelOpenFailure, Disconnect};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::sync::watch;
use tokio::time::{sleep, timeout};

use super::client::{self, Client, EndReason, Speaker};
use super::login::{self, Auth};
use super::{
    AgentLogin, Busy, Closed, Context, Event, Options, Prompt, Saved, SessionError, Sessions,
    open_stream,
};
use crate::address::Target;
use crate::algorithms::Algorithms;
use crate::settings::Login;
use crate::tree::{Id, Tree, TreeError};
use crate::vault::Secret;

/// How long an unused connection stays open.
pub(super) const PAUSE: Duration = Duration::from_secs(60);

/// How to log in to a jump host.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum JumpLogin {
    /// With the user name of the target, or without one.
    Ask,
    Agent(AgentLogin),
    /// Asked for only when it is needed.
    Credential(Id),
}

/// A jump host, with its settings at the time of connecting.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Hop {
    pub id: Id,
    pub name: String,
    pub target: Target,
    pub login: JumpLogin,
    pub algorithms: Algorithms,
}

impl Hop {
    /// The jump hosts of a connection, starting with the first one to connect
    /// to. `agent` is where the SSH agent listens.
    pub fn chain(tree: &Tree, id: Id, agent: Option<PathBuf>) -> Result<Vec<Self>, TreeError> {
        Self::through(tree, tree.jumps(id)?, agent)
    }

    /// These connections one after the other.
    pub fn through(
        tree: &Tree,
        ids: Vec<Id>,
        agent: Option<PathBuf>,
    ) -> Result<Vec<Self>, TreeError> {
        ids.into_iter()
            .map(|id| {
                let (item, target) = tree.get(id).zip(tree.target(id)).ok_or(TreeError::NoItem)?;
                let login = match tree.effective(id, |s| &s.login).value {
                    Login::Ask { .. } => JumpLogin::Ask,
                    Login::Credential { id } | Login::Own { id } => JumpLogin::Credential(id),
                    Login::Agent { key, .. } => JumpLogin::Agent(AgentLogin {
                        socket: agent.clone(),
                        key,
                    }),
                };
                Ok(Self {
                    id,
                    name: item.name.clone(),
                    target,
                    login,
                    algorithms: tree.effective(id, |s| &s.algorithms).value,
                })
            })
            .collect()
    }

    fn place(&self) -> String {
        format!("Jump host “{}”", self.name)
    }
}

/// What makes two connections to a jump host the same: where it is, how to log
/// in, what is allowed, and the way there. A new name does not matter.
type Key = (Vec<(Id, Target, JumpLogin, Algorithms)>, PathBuf);

fn key(way: &[Hop], options: &Options) -> Key {
    let hops = way.iter().map(|hop| {
        let (target, login) = (hop.target.clone(), hop.login.clone());
        (hop.id, target, login, hop.algorithms.clone())
    });
    (hops.collect(), options.known_hosts.path().to_owned())
}

#[derive(Clone)]
enum Phase {
    /// One session is connecting and logging in.
    Connecting,
    Open(Arc<Connection>),
    Failed(SessionError),
    /// That session was closed before it was done. Somebody else has to try.
    Abandoned,
}

struct Slot(watch::Sender<Phase>);

#[derive(Default)]
struct Slots(Mutex<HashMap<Key, Arc<Slot>>>);

impl Slots {
    fn lock(&self) -> MutexGuard<'_, HashMap<Key, Arc<Slot>>> {
        // Nothing in here can be left half done.
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Removes this very slot, not one that has taken its place.
    fn remove(&self, key: &Key, slot: &Arc<Slot>) {
        let mut slots = self.lock();
        if slots.get(key).is_some_and(|other| Arc::ptr_eq(other, slot)) {
            slots.remove(key);
        }
    }
}

pub(super) struct Jumps {
    slots: Slots,
    pub(super) pause: Duration,
    /// Ropewalk is about to quit.
    quit: watch::Sender<bool>,
}

impl Jumps {
    pub(super) fn new(pause: Duration) -> Self {
        Self {
            slots: Slots::default(),
            pause,
            quit: watch::Sender::new(false),
        }
    }

    pub(super) fn quit(&self) {
        self.quit.send_replace(true);
    }
}

/// A connection to a jump host, ready to go through.
struct Connection {
    handle: Handle<Client>,
    place: String,
    name: String,
    ended: EndReason,
    /// Resolves when the connection is gone.
    gone: Closed,
    /// The connection that this one goes through.
    through: Option<Arc<Connection>>,
    users: watch::Sender<usize>,
}

/// Keeps a connection to a jump host open.
pub(super) struct Lease(Arc<Connection>);

impl Lease {
    /// The caller holds the lock on the slots, so that the connection cannot
    /// be given up at the same moment.
    fn new(connection: &Arc<Connection>) -> Self {
        connection.users.send_modify(|users| *users += 1);
        Self(connection.clone())
    }

    pub(super) fn name(&self) -> &str {
        &self.0.name
    }

    /// A stream to the next host.
    pub(super) async fn open(
        &self,
        target: &Target,
    ) -> Result<impl AsyncRead + AsyncWrite + Unpin + Send + 'static, SessionError> {
        let (host, port) = (target.host.clone(), target.port.into());
        let channel = self
            .0
            .handle
            .channel_open_direct_tcpip(host, port, "127.0.0.1", 0)
            .await
            .map_err(|error| match error {
                russh::Error::ChannelOpenFailure(reason) => SessionError::NotForwarded {
                    jump: self.0.name.clone(),
                    address: target.address(),
                    reason: match reason {
                        ChannelOpenFailure::AdministrativelyProhibited => {
                            "it does not allow connections to other hosts"
                        }
                        ChannelOpenFailure::ConnectFailed => {
                            "the host was not found or does not answer"
                        }
                        _ => "it refused without a reason",
                    },
                },
                other => other.into(),
            })?;
        Ok(channel.into_stream())
    }
}

impl Drop for Lease {
    fn drop(&mut self) {
        self.0.users.send_modify(|users| *users -= 1);
    }
}

/// If a jump host was lost, that is the reason for what happened behind it.
pub(super) async fn explain(leases: &[Lease], error: SessionError) -> SessionError {
    use SessionError as E;
    let lost = matches!(
        error,
        E::ConnectionLost | E::NotResponding | E::ClosedBeforeLogin | E::ClosedDuringLogin
    );
    let Some(last) = leases.last().filter(|_| lost) else {
        return error;
    };
    // The news travels from the first jump host to the last one.
    if timeout(Duration::from_millis(500), last.0.gone.wait())
        .await
        .is_err()
    {
        return error;
    }
    sleep(Duration::from_millis(50)).await;
    for Lease(jump) in leases {
        if jump.gone.is_closed() {
            let reason = jump.ended.wait().await.unwrap_or(E::ConnectionLost);
            return reason.at(&jump.place);
        }
    }
    error
}

/// Connects to all jump hosts of a session, one through the other. What is
/// open already is used again.
pub(super) async fn open_all(
    sessions: &Sessions,
    options: &Options,
    context: &Context,
    leases: &mut Vec<Lease>,
) -> Result<(), SessionError> {
    for number in 1..=options.jumps.len() {
        let way = &options.jumps[..number];
        let lease = open(sessions, way, options, context, leases).await?;
        leases.push(lease);
    }
    Ok(())
}

/// Takes a connection back if the session that was making it goes away.
struct Attempt<'a> {
    jumps: &'a Jumps,
    key: &'a Key,
    slot: Arc<Slot>,
}

impl Attempt<'_> {
    fn finish(&self, phase: Phase) {
        if !matches!(phase, Phase::Open(_)) {
            self.jumps.slots.remove(self.key, &self.slot);
        }
        self.slot.0.send_replace(phase);
    }
}

impl Drop for Attempt<'_> {
    fn drop(&mut self) {
        if matches!(*self.slot.0.borrow(), Phase::Connecting) {
            self.finish(Phase::Abandoned);
        }
    }
}

async fn open(
    sessions: &Sessions,
    way: &[Hop],
    options: &Options,
    context: &Context,
    before: &[Lease],
) -> Result<Lease, SessionError> {
    let jumps = &sessions.jumps;
    let key = key(way, options);
    let through = before.last().map(|lease| &lease.0);
    loop {
        let (slot, first) = {
            let mut slots = jumps.slots.lock();
            match slots.get(&key) {
                Some(slot) => (slot.clone(), false),
                None => {
                    let slot = Arc::new(Slot(watch::Sender::new(Phase::Connecting)));
                    slots.insert(key.clone(), slot.clone());
                    (slot, true)
                }
            }
        };
        if first {
            let attempt = Attempt {
                jumps,
                key: &key,
                slot: slot.clone(),
            };
            return match connect(sessions, way, options, context, before).await {
                Ok(connection) => {
                    let lease = Lease::new(&connection);
                    attempt.finish(Phase::Open(connection.clone()));
                    drop(attempt);
                    keep(sessions, key, slot, connection);
                    Ok(lease)
                }
                Err(error) => {
                    attempt.finish(if context.closed.is_closed() {
                        Phase::Abandoned
                    } else {
                        Phase::Failed(error.clone())
                    });
                    Err(error)
                }
            };
        }

        let mut phases = slot.0.subscribe();
        // The sender is in `slot`, so this does not fail.
        let phase = match phases.wait_for(|p| !matches!(p, Phase::Connecting)).await {
            Ok(phase) => phase.clone(),
            Err(_) => return Err(SessionError::Cancelled),
        };
        match phase {
            Phase::Open(connection) => {
                let same_way = match (&connection.through, through) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Arc::ptr_eq(a, b),
                    _ => false,
                };
                let slots = jumps.slots.lock();
                let current = slots.get(&key).is_some_and(|s| Arc::ptr_eq(s, &slot));
                if current && same_way && !connection.gone.is_closed() {
                    return Ok(Lease::new(&connection));
                }
                drop(slots);
                // It is about to go away.
                jumps.slots.remove(&key, &slot);
            }
            // The same question again for each session would not help, and
            // wrong passwords could lock the account.
            Phase::Failed(error) => return Err(error),
            Phase::Abandoned | Phase::Connecting => {}
        }
    }
}

/// Says goodbye to a jump host, also when the session is closed meanwhile.
struct Goodbye<'a> {
    sessions: &'a Sessions,
    handle: Option<Handle<Client>>,
}

impl Drop for Goodbye<'_> {
    fn drop(&mut self) {
        if let Some(handle) = self.handle.take() {
            let busy = Busy::new(self.sessions);
            self.sessions.runtime.spawn(async move {
                disconnect(&handle).await;
                drop(busy);
            });
        }
    }
}

pub(super) async fn disconnect(handle: &Handle<Client>) {
    let goodbye = handle.disconnect(Disconnect::ByApplication, "", "");
    let _ = timeout(Duration::from_secs(1), goodbye).await;
}

async fn connect(
    sessions: &Sessions,
    way: &[Hop],
    options: &Options,
    context: &Context,
    before: &[Lease],
) -> Result<Arc<Connection>, SessionError> {
    // The caller always gives at least one.
    let Some(hop) = way.last() else {
        return Err(SessionError::Cancelled);
    };
    let place = hop.place();
    let asking = match options.jumps.len() {
        1 => place.clone(),
        count => format!("{place}, {} of {count}", way.len()),
    };
    let context = context.asking(asking);
    let result = connect_hop(sessions, hop, options, &context, before).await;
    match result {
        Ok((handle, ended, gone)) => Ok(Arc::new(Connection {
            handle,
            place,
            name: hop.name.clone(),
            ended,
            gone,
            through: before.last().map(|lease| lease.0.clone()),
            users: watch::Sender::new(0),
        })),
        Err(error) => Err(explain(before, error).await.at(&place)),
    }
}

async fn connect_hop(
    sessions: &Sessions,
    hop: &Hop,
    options: &Options,
    context: &Context,
    before: &[Lease],
) -> Result<(Handle<Client>, EndReason, Closed), SessionError> {
    let mut target = hop.target.clone();
    let auth = auth(hop, &mut target, context).await?;
    let ended = EndReason::default();
    let speaker = Speaker::new(context.clone());
    let connect = async {
        let host = client::Host {
            target: &target,
            algorithms: &hop.algorithms,
            options,
            speaker: speaker.clone(),
            ended: ended.clone(),
        };
        match before.last() {
            Some(lease) => client::connect(lease.open(&target).await?, host).await,
            None => client::connect(open_stream(&target).await?, host).await,
        }
    };
    let (handle, gone) = context.limit(options.connect_timeout, connect).await?;
    let mut goodbye = Goodbye {
        sessions,
        handle: Some(handle),
    };
    if let Some(handle) = &mut goodbye.handle {
        login::login(handle, target, auth, &hop.algorithms, &ended, context).await?;
    }
    // From here on it belongs to nobody in particular.
    speaker.release();
    match goodbye.handle.take() {
        Some(handle) => Ok((handle, ended, gone)),
        None => Err(SessionError::Cancelled),
    }
}

async fn auth(hop: &Hop, target: &mut Target, context: &Context) -> Result<Auth, SessionError> {
    let id = match &hop.login {
        JumpLogin::Ask => return Ok(Auth::default()),
        JumpLogin::Agent(agent) => return Auth::new(None, None, Some(agent)).await,
        JumpLogin::Credential(id) => *id,
    };
    let credential = context
        .ask(|reply| Prompt::Credential { id, reply })
        .await
        .ok_or(SessionError::VaultLocked)?;
    let Some(credential) = credential else {
        let text = format!(
            "The credential for the jump host “{}” no longer exists. Edit that connection to \
             choose another one.",
            hop.name
        );
        context.emit(Event::Notice(text)).await;
        return Ok(Auth::default());
    };
    target.user = Some(credential.user.clone());
    match &credential.secret {
        Secret::Password(password) => {
            Auth::new(None, Some(Saved::Password(password.clone())), None).await
        }
        Secret::KeyFile { path, passphrase } => {
            let saved = passphrase.clone().map(Saved::Passphrase);
            Auth::new(Some(path.as_ref()), saved, None).await
        }
    }
}

/// Watches over an open connection, and closes it some time after its last
/// session.
fn keep(sessions: &Sessions, key: Key, slot: Arc<Slot>, connection: Arc<Connection>) {
    let (jumps, busy) = (sessions.jumps.clone(), Busy::new(sessions));
    sessions.runtime.spawn(async move {
        let _busy = busy;
        let mut users = connection.users.subscribe();
        let mut quit = jumps.quit.subscribe();
        loop {
            let unused = async {
                loop {
                    let _ = users.wait_for(|users| *users == 0).await;
                    tokio::select! {
                        () = sleep(jumps.pause) => break,
                        _ = quit.wait_for(|quit| *quit) => break,
                        // Used again, so the time starts anew.
                        _ = users.changed() => {}
                    }
                }
            };
            tokio::select! {
                () = connection.gone.wait() => break,
                () = unused => {}
            }
            let mut slots = jumps.slots.lock();
            // A session may have come at the last moment.
            if *connection.users.borrow() == 0 {
                if slots.get(&key).is_some_and(|s| Arc::ptr_eq(s, &slot)) {
                    slots.remove(&key);
                }
                break;
            }
        }
        jumps.slots.remove(&key, &slot);
        disconnect(&connection.handle).await;
        tracing::info!("connection to a jump host closed");
    });
}
