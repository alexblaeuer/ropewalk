//! A small SSH server for tests. Its "shell" repeats what it gets and knows a
//! few commands: `exit`, `drop` and `flood <bytes>`. It can also be a jump host.

use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use russh::keys::{Algorithm, PrivateKey, PublicKey};
use russh::server::{self, Auth, ChannelOpenHandle, Msg, Response, Session};
use russh::{
    Channel, ChannelId, ChannelOpenFailure, Disconnect, MethodKind, MethodSet, Preferred, Pty,
};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::Notify;

pub fn new_key() -> PrivateKey {
    PrivateKey::random(&mut russh::keys::key::safe_rng(), Algorithm::Ed25519).unwrap()
}

pub fn flood_byte(position: usize) -> u8 {
    b'a' + (position % 23) as u8
}

/// Which logins the server accepts.
#[derive(Clone, Default)]
pub struct Setup {
    pub password: Option<&'static str>,
    pub key: Option<PublicKey>,
    /// Password and code. With an empty code, only the password is asked for.
    pub questions: Option<(&'static str, &'static str)>,
    /// Does not connect to other hosts.
    pub no_forwarding: bool,
    /// What the shell shows when it starts.
    pub greeting: Option<&'static str>,
    /// Shows nothing by itself.
    pub silent: bool,
    /// The SSH methods that it supports, if not the usual ones.
    pub preferred: Option<Preferred>,
    /// Otherwise a new Ed25519 key.
    pub host_key: Option<PrivateKey>,
}

impl Setup {
    pub fn password(password: &'static str) -> Self {
        Self {
            password: Some(password),
            ..Self::default()
        }
    }

    pub fn key(key: &PrivateKey) -> Self {
        Self {
            key: Some(key.public_key().clone()),
            ..Self::default()
        }
    }

    fn methods(&self) -> MethodSet {
        let mut methods = MethodSet::empty();
        if self.password.is_some() {
            methods.push(MethodKind::Password);
        }
        if self.key.is_some() {
            methods.push(MethodKind::PublicKey);
        }
        if self.questions.is_some() {
            methods.push(MethodKind::KeyboardInteractive);
        }
        methods
    }
}

type Received = Arc<Mutex<HashMap<usize, Vec<u8>>>>;

pub struct TestServer {
    pub port: u16,
    pub host_key: PublicKey,
    /// Login attempts other than "none".
    pub logins: Arc<AtomicUsize>,
    pub open: Arc<AtomicUsize>,
    /// Who tried to log in last with a password.
    pub user: Arc<Mutex<String>>,
    /// Everything typed, by connection.
    pub received: Received,
    /// How many connections there were so far.
    pub total: Arc<AtomicUsize>,
    drop_all: Arc<Notify>,
    task: tokio::task::JoinHandle<()>,
}

impl Drop for TestServer {
    fn drop(&mut self) {
        self.task.abort();
    }
}

impl TestServer {
    /// Ends all connections, like a server that shuts down.
    pub fn drop_all(&self) {
        self.drop_all.notify_waiters();
    }

    pub async fn start(setup: Setup) -> Self {
        let host_key = setup.host_key.clone().unwrap_or_else(new_key);
        let public = host_key.public_key().clone();
        let mut config = server::Config::default();
        config.keys = vec![host_key];
        config.methods = setup.methods();
        if let Some(preferred) = &setup.preferred {
            config.preferred = preferred.clone();
        }
        config.auth_rejection_time = Duration::from_millis(5);
        let config = Arc::new(config);
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        let (logins, open): (Arc<AtomicUsize>, Arc<AtomicUsize>) = Default::default();
        let user = Arc::<Mutex<String>>::default();
        let shell = Shell {
            setup,
            logins: logins.clone(),
            user: user.clone(),
            line: Vec::new(),
            received: Received::default(),
            number: 0,
            tunnels: HashSet::new(),
        };
        let (total, drop_all): (Arc<AtomicUsize>, Arc<Notify>) = Default::default();
        let (count, dropping) = (total.clone(), drop_all.clone());
        let received = shell.received.clone();
        let counter = open.clone();
        let task = tokio::spawn(async move {
            let mut number = 0;
            while let Ok((stream, _)) = listener.accept().await {
                number += 1;
                let (config, mut shell, counter) = (config.clone(), shell.clone(), counter.clone());
                shell.number = number;
                count.fetch_add(1, Ordering::SeqCst);
                let dropping = dropping.clone();
                tokio::spawn(async move {
                    counter.fetch_add(1, Ordering::SeqCst);
                    if let Ok(mut session) = server::run_stream(config, stream, shell).await {
                        let handle = session.handle();
                        tokio::select! {
                            _ = &mut session => {}
                            () = dropping.notified() => {
                                let reason = Disconnect::ByApplication;
                                let _ = handle
                                    .disconnect(reason, "going down".into(), "".into())
                                    .await;
                            }
                        }
                    }
                    counter.fetch_sub(1, Ordering::SeqCst);
                });
            }
        });
        Self {
            port,
            host_key: public,
            logins,
            open,
            user,
            received,
            total,
            drop_all,
            task,
        }
    }
}

#[derive(Clone)]
struct Shell {
    setup: Setup,
    logins: Arc<AtomicUsize>,
    user: Arc<Mutex<String>>,
    line: Vec<u8>,
    received: Received,
    number: usize,
    /// Channels to other hosts. Their data is not typed text.
    tunnels: HashSet<ChannelId>,
}

impl Shell {
    /// Offers the same methods again after a failure, like OpenSSH does. By
    /// itself, russh would remove the one that has failed.
    fn accept_if(&self, accept: bool) -> Result<Auth, russh::Error> {
        Ok(if accept {
            Auth::Accept
        } else {
            Auth::Reject {
                proceed_with_methods: Some(self.setup.methods()),
                partial_success: false,
            }
        })
    }
}

impl server::Handler for Shell {
    type Error = russh::Error;

    async fn auth_password(&mut self, user: &str, password: &str) -> Result<Auth, Self::Error> {
        user.clone_into(&mut self.user.lock().unwrap());
        self.logins.fetch_add(1, Ordering::SeqCst);
        self.accept_if(self.setup.password == Some(password))
    }

    async fn auth_publickey(
        &mut self,
        _user: &str,
        key: server::VerifiedPublicKey<'_>,
    ) -> Result<Auth, Self::Error> {
        self.logins.fetch_add(1, Ordering::SeqCst);
        let expected = self.setup.key.as_ref().map(PublicKey::key_data);
        self.accept_if(expected == Some(key.public_key.key_data()))
    }

    async fn auth_keyboard_interactive<'a>(
        &'a mut self,
        _user: &str,
        _submethods: &str,
        response: Option<Response<'a>>,
    ) -> Result<Auth, Self::Error> {
        let Some((password, code)) = self.setup.questions else {
            return Ok(Auth::reject());
        };
        let expected = if code.is_empty() { 1 } else { 2 };
        let Some(response) = response else {
            return Ok(Auth::Partial {
                name: "Two steps".into(),
                instructions: "".into(),
                prompts: [("Password: ".into(), false), ("Code: ".into(), true)]
                    .into_iter()
                    .take(expected)
                    .collect(),
            });
        };
        self.logins.fetch_add(1, Ordering::SeqCst);
        let answers: Vec<_> = response.collect();
        self.accept_if(
            answers.len() == expected
                && answers[0] == password.as_bytes()
                && answers.get(1).is_none_or(|a| *a == code.as_bytes()),
        )
    }

    async fn channel_open_session(
        &mut self,
        _channel: Channel<Msg>,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        reply.accept().await;
        Ok(())
    }

    async fn channel_open_direct_tcpip(
        &mut self,
        channel: Channel<Msg>,
        host: &str,
        port: u32,
        _originator: &str,
        _originator_port: u32,
        reply: ChannelOpenHandle,
        _session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.setup.no_forwarding {
            reply
                .reject(ChannelOpenFailure::AdministrativelyProhibited)
                .await;
            return Ok(());
        }
        let Ok(mut stream) = TcpStream::connect((host, port as u16)).await else {
            reply.reject(ChannelOpenFailure::ConnectFailed).await;
            return Ok(());
        };
        self.tunnels.insert(channel.id());
        reply.accept().await;
        tokio::spawn(async move {
            let mut channel = channel.into_stream();
            let _ = tokio::io::copy_bidirectional(&mut channel, &mut stream).await;
        });
        Ok(())
    }

    async fn pty_request(
        &mut self,
        channel: ChannelId,
        term: &str,
        columns: u32,
        rows: u32,
        _width: u32,
        _height: u32,
        _modes: &[(Pty, u32)],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        if self.setup.silent {
            return Ok(());
        }
        session.data(
            channel,
            format!("pty {term} {columns}x{rows}\r\n").into_bytes(),
        )?;
        Ok(())
    }

    async fn shell_request(
        &mut self,
        channel: ChannelId,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.channel_success(channel)?;
        if let Some(greeting) = self.setup.greeting {
            session.data(channel, greeting.as_bytes().to_vec())?;
        }
        Ok(())
    }

    async fn window_change_request(
        &mut self,
        channel: ChannelId,
        columns: u32,
        rows: u32,
        _width: u32,
        _height: u32,
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        session.data(channel, format!("size {columns}x{rows}\r\n").into_bytes())?;
        Ok(())
    }

    async fn data(
        &mut self,
        channel: ChannelId,
        data: &[u8],
        session: &mut Session,
    ) -> Result<(), Self::Error> {
        if self.tunnels.contains(&channel) {
            return Ok(());
        }
        let mut received = self.received.lock().unwrap();
        received.entry(self.number).or_default().extend(data);
        drop(received);
        self.line.extend_from_slice(data);
        if !self.line.ends_with(b"\r") {
            session.data(channel, data.to_vec())?;
            return Ok(());
        }
        let line = String::from_utf8(std::mem::take(&mut self.line)).unwrap();
        let line = line.trim_start_matches("hello").trim_end();
        if line == "exit" {
            session.exit_status_request(channel, 7)?;
            session.close(channel)?;
        } else if line == "leave" {
            session.close(channel)?;
        } else if line == "kill" {
            session.exit_signal_request(channel, russh::Sig::HUP, false, "", "")?;
            session.close(channel)?;
        } else if line == "drop" {
            return Err(russh::Error::HUP);
        } else if let Some(total) = line.strip_prefix("flood ") {
            let (total, handle): (usize, _) = (total.parse().unwrap(), session.handle());
            tokio::spawn(async move {
                let mut sent = 0;
                while sent < total {
                    let end = total.min(sent + 32 * 1024);
                    let piece: Vec<u8> = (sent..end).map(flood_byte).collect();
                    if handle.data(channel, piece).await.is_err() {
                        break;
                    }
                    sent = end;
                }
            });
        }
        Ok(())
    }
}
