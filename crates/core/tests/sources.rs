//! A source that has nothing in common with NetBox: IDs are texts, its users
//! define the levels, and it does not use the network.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Duration;

use ropewalk_core::inventory::{
    Access, Answer, Catalog, Choice, Device, Filter, Found, Group, Groups, Kind, Level, Server,
    ServerError, Shape, Source, SourceError, Sources,
};
use ropewalk_core::storage::Storage;
use tokio::runtime::Handle;

const ROOM: &str = "17b0a5a1-6f0e-4c53-9d0c-6b0a6f0f7c11";
const EMPTY_ROOM: &str = "17b0a5a1-6f0e-4c53-9d0c-6b0a6f0f7c12";
const HALL: &str = "hall/north";

#[derive(Default)]
struct Other {
    /// How many reads were started, and how many got to the end.
    started: Arc<AtomicUsize>,
    ended: Arc<AtomicUsize>,
    delay: Duration,
}

fn level(key: &str, within: &[&str]) -> Level {
    Level {
        key: key.into(),
        name: key.to_uppercase(),
        within: within.iter().map(|key| (*key).into()).collect(),
        ..Level::default()
    }
}

/// Only known after connecting.
fn defined_by_the_user() -> Shape {
    Shape {
        kinds: vec![Kind {
            key: "node".into(),
            one: "node".into(),
            many: "nodes".into(),
        }],
        levels: vec![level("hall", &[]), level("room", &["hall"])],
        filters: vec![Filter {
            key: "owner".into(),
            name: "Owners".into(),
            ..Filter::default()
        }],
    }
}

fn node(id: &str, name: &str, room: Option<&str>) -> Device {
    let mut device = Device {
        kind: "node".into(),
        id: id.into(),
        name: name.into(),
        address: "10.0.0.1".parse().ok(),
        labels: [("owner".into(), vec!["me".into()])].into(),
        ..Device::default()
    };
    if let Some(room) = room {
        device.places.insert("room".into(), room.into());
    }
    device
}

impl Source for Other {
    fn key(&self) -> &'static str {
        "other"
    }

    fn name(&self) -> &'static str {
        "Other"
    }

    fn new_server(&self) -> Server {
        Server::empty(self.key())
    }

    fn shape(&self) -> Shape {
        Shape::default()
    }

    fn catalog(&self, _: Access, _: bool) -> Answer<Catalog> {
        Box::pin(async {
            let group = |name: &str, inside: &[(&str, &str)]| Group {
                name: name.into(),
                parent: None,
                inside: inside
                    .iter()
                    .map(|(level, id)| ((*level).into(), (*id).into()))
                    .collect(),
            };
            let rooms = [
                (ROOM.into(), group("Room\u{1b}[31m 1", &[("hall", HALL)])),
                (EMPTY_ROOM.into(), group("Room 2", &[("hall", HALL)])),
            ];
            let halls = [(HALL.into(), group("North", &[]))];
            Ok(Catalog {
                version: "1".into(),
                shape: defined_by_the_user(),
                groups: Groups(
                    [("room".into(), rooms.into()), ("hall".into(), halls.into())].into(),
                ),
                labels: [("owner".into(), vec![Choice::new("me", "Me")])].into(),
                ..Catalog::default()
            })
        })
    }

    fn devices(&self, _: Access, catalog: Arc<Catalog>) -> Answer<Found> {
        let (started, ended) = (self.started.clone(), self.ended.clone());
        let delay = self.delay;
        Box::pin(async move {
            started.fetch_add(1, Ordering::SeqCst);
            tokio::time::sleep(delay).await;
            ended.fetch_add(1, Ordering::SeqCst);
            let groups = catalog.groups.clone();
            let mut devices = vec![
                node("a", "one\n\u{202e}", Some(ROOM)),
                node("a", "twice", Some(ROOM)),
                node("b", "two", None),
                node("c\nd", "bad ID", None),
            ];
            for device in &mut devices {
                groups.complete(&mut device.places);
            }
            // This source ignores the filters.
            let mut other = node("e", "of somebody else", None);
            other.labels.clear();
            devices.push(other);
            Ok(Found { groups, devices })
        })
    }
}

fn sources(other: Other) -> Sources {
    let pause = Duration::from_millis(1);
    Sources::with(Handle::current(), pause, vec![Arc::new(other)])
}

fn server() -> Server {
    let mut server = Server {
        name: "Mine".into(),
        address: "https://other.example".into(),
        levels: ["room".into(), "hall".into()].into(),
        ..Server::empty("other")
    };
    let owner = vec![Choice::new("me", "Me")];
    server.filters.chosen.insert("owner".into(), owner);
    server
}

#[tokio::test]
async fn another_source_gets_everything_after_reading() {
    let sources = sources(Other::default());
    let mut server = server();
    let catalog = sources.catalog(server.clone(), "t".into()).await.unwrap();
    assert_eq!(
        catalog.choices("owner"),
        Some(vec![Choice::new("me", "Me")])
    );
    assert_eq!(catalog.choices("site"), None);

    let inventory = sources.sync(server.clone(), "t".into()).await.unwrap();
    let names: Vec<_> = inventory.devices.iter().map(|d| &*d.name).collect();
    assert_eq!(names, ["one", "two"]);
    let room = inventory.groups.get("room", ROOM).unwrap();
    assert!(!room.name.contains('\u{1b}'));

    // The kept state is enough to show it, without the source.
    let folder = tempfile::tempdir().unwrap();
    let part = |name: &str| Some(folder.path().join(name));
    let storage = Storage::new(Handle::current(), part("config"), part("cache"));
    // Before the first save, to know that nothing is overwritten.
    assert_eq!(storage.load_servers().await, Ok(vec![]));
    storage.save_servers(vec![server.clone()]).await.unwrap();
    assert_eq!(storage.load_servers().await, Ok(vec![server.clone()]));
    let saved = storage.save_inventory(server.id, inventory.into()).await;
    saved.unwrap();
    let inventory = storage.load_inventory(server.id).await.unwrap().unwrap();
    let view = inventory.view(&server);
    assert_eq!(view.summary.devices, [(2, "nodes".into())]);
    assert_eq!(view.summary.groups, 2);
    let (level, id, hall) = &view.root.groups[0];
    assert_eq!((&**level, &**id), ("hall", HALL));
    assert_eq!((&*hall.groups[0].0, &*hall.groups[0].1), ("room", ROOM));
    assert_eq!(view.root.devices.len(), 1);
    server.hide_empty = false;
    assert_eq!(inventory.view(&server).summary.groups, 3);
}

#[tokio::test]
async fn unknown_sources_and_filters_are_refused() {
    let sources = sources(Other::default());
    let mut unknown = server();
    unknown.source = "later".into();
    // It can be kept, but not read.
    assert_eq!(unknown.check(), Ok(()));
    let error = sources.sync(unknown, "t".into()).await.unwrap_err();
    let error = error.downcast::<SourceError>().unwrap();
    assert_eq!(*error, SourceError::Unknown("later".into()));

    let mut server = server();
    server.filters.chosen.insert("site".into(), vec![]);
    let error = sources.sync(server, "t".into()).await.unwrap_err();
    let error = error.downcast::<ServerError>().unwrap();
    assert_eq!(*error, ServerError::Unknown("site".into()));
}

#[tokio::test]
async fn dropping_a_call_stops_it() {
    let other = Other {
        delay: Duration::from_millis(200),
        ..Other::default()
    };
    let (started, ended) = (other.started.clone(), other.ended.clone());
    let sources = sources(other);
    let call = sources.sync(server(), "t".into());
    let waited = tokio::time::timeout(Duration::from_millis(50), call).await;
    assert!(waited.is_err());
    tokio::time::sleep(Duration::from_millis(400)).await;
    assert_eq!(started.load(Ordering::SeqCst), 1);
    assert_eq!(ended.load(Ordering::SeqCst), 0);
}
