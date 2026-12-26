//! Every SSH method against a server that supports only this one.
//! Known hosts are always a temporary file.

// This file does not need all of it.
#[allow(dead_code)]
mod server;

use std::time::Duration;

use ropewalk_core::algorithms::{Algorithms, METHODS, Method, Purpose, Selection, Strength};
use ropewalk_core::known_hosts::KnownHosts;
use ropewalk_core::session::{
    End, Event, HostKeyChoice, Options, Prompt, Session, SessionError, Sessions, TerminalSize,
};
use russh::keys::ssh_key::private::RsaKeypair;
use russh::keys::{Algorithm, PrivateKey};
use russh::{Preferred, cipher, kex, mac};
use server::{Setup, TestServer};
use tokio::task::JoinSet;
use tokio::time::timeout;

/// A server that supports only this method for its purpose.
async fn server_with(method: &Method) -> TestServer {
    let mut preferred = Preferred::default();
    let mut host_key = None;
    let name = method.name;
    match method.purpose {
        Purpose::KeyExchange => {
            preferred.kex = vec![kex::Name::try_from(name).unwrap()].into();
        }
        Purpose::Encryption => {
            preferred.cipher = vec![cipher::Name::try_from(name).unwrap()].into();
        }
        Purpose::Integrity => {
            preferred.mac = vec![mac::Name::try_from(name).unwrap()].into();
            // The first ones in the usual list bring their own check.
            preferred.cipher = vec![cipher::AES_256_CTR].into();
        }
        Purpose::HostKey => {
            let algorithm: Algorithm = name.parse().unwrap();
            preferred.key = vec![algorithm.clone()].into();
            let mut random = russh::keys::key::safe_rng();
            host_key = Some(if matches!(algorithm, Algorithm::Rsa { .. }) {
                RsaKeypair::random(&mut random, 2048).unwrap().into()
            } else {
                PrivateKey::random(&mut random, algorithm).unwrap()
            });
        }
    }
    TestServer::start(Setup {
        preferred: Some(preferred),
        host_key,
        ..Setup::password("right")
    })
    .await
}

/// Connects, and says why if that was not possible.
async fn connect(server: &TestServer, algorithms: Algorithms) -> Result<(), SessionError> {
    let folder = tempfile::tempdir().unwrap();
    let size = TerminalSize {
        columns: 80,
        rows: 24,
    };
    let target = format!("tester@127.0.0.1:{}", server.port);
    let hosts = KnownHosts::new(folder.path().join("known_hosts"));
    let mut options = Options::new(target.parse().unwrap(), hosts, size);
    options.algorithms = algorithms;
    // The largest groups are slow without optimisation.
    options.connect_timeout = Duration::from_secs(50);
    let sessions = Sessions::new(tokio::runtime::Handle::current());
    let (_session, events) = Session::start(&sessions, options);
    loop {
        let event = timeout(Duration::from_secs(55), events.recv()).await;
        match event.expect("no event in time").unwrap() {
            Event::Connected => return Ok(()),
            Event::Disconnected(End::Failed(error)) => return Err(error),
            Event::Disconnected(end) => panic!("{end:?}"),
            Event::Prompt(Prompt::HostKey(_, reply)) => reply.send(HostKeyChoice::AcceptOnce),
            Event::Prompt(Prompt::Secret { reply, .. }) => reply.send("right".into()),
            _ => {}
        }
    }
}

/// For each method: it works when allowed, and is refused when it is not.
async fn check_all(purpose: Purpose) {
    let mut tasks = JoinSet::new();
    for method in METHODS.iter().filter(|m| m.purpose == purpose) {
        tasks.spawn(async move {
            let name = method.name;
            let server = server_with(method).await;
            let all = Algorithms::Own(Selection::new(|_| true));
            assert_eq!(connect(&server, all).await, Ok(()), "{name}");

            let others = Algorithms::Own(Selection::new(|m| m.name != name));
            let refused = SessionError::NothingInCommon {
                purpose: Some(purpose),
                offered: vec![name.to_owned()],
            };
            assert_eq!(connect(&server, others).await, Err(refused.clone()));
            if method.strength > Strength::Acceptable {
                let default = connect(&server, Algorithms::default()).await;
                assert_eq!(default, Err(refused), "{name}");
            }
        });
    }
    while let Some(result) = tasks.join_next().await {
        result.unwrap();
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn key_exchange_methods() {
    check_all(Purpose::KeyExchange).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn host_key_types() {
    check_all(Purpose::HostKey).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn encryption_methods() {
    check_all(Purpose::Encryption).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn integrity_check_methods() {
    check_all(Purpose::Integrity).await;
}
