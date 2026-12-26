//! Reading from a NetBox server that is played by `wiremock`.

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use ropewalk_core::inventory::{
    Choice, Filters, Inventory, ReadError, Server, ServerError, Source, Sources,
};
use ropewalk_core::netbox::{NetBox, NetBoxError};
use ropewalk_core::storage::{Storage, StorageError};
use serde_json::{Value, json};
use tokio::runtime::Handle;
use wiremock::matchers::{method, path, query_param, query_param_is_missing};
use wiremock::{Mock, MockServer, ResponseTemplate};

const TOKEN: &str = "nbt_abc.SECRETSECRET";

fn netbox() -> Sources {
    let pause = Duration::from_millis(1);
    Sources::with(Handle::current(), pause, vec![Arc::new(NetBox)])
}

fn reason(error: ReadError) -> NetBoxError {
    *error.downcast().unwrap()
}

fn server(mock: &MockServer) -> Server {
    Server {
        name: "HQ".into(),
        address: mock.uri(),
        ..NetBox.new_server()
    }
}

fn page(results: Value, next: Option<String>) -> ResponseTemplate {
    ResponseTemplate::new(200).set_body_json(json!({
        "count": 0, "next": next, "previous": null, "results": results,
    }))
}

async fn answer(mock: &MockServer, at: &str, answer: ResponseTemplate) {
    let at = path(format!("/api/{at}"));
    let mock_answer = Mock::given(method("GET")).and(at).respond_with(answer);
    // Before the ones of `start`.
    mock_answer.with_priority(1).mount(mock).await;
}

const LISTS: [&str; 11] = [
    "dcim/regions/",
    "dcim/site-groups/",
    "dcim/sites/",
    "dcim/locations/",
    "dcim/device-roles/",
    "dcim/platforms/",
    "dcim/racks/",
    "dcim/manufacturers/",
    "dcim/device-types/",
    "tenancy/tenants/",
    "extras/tags/",
];

/// A server with nested regions and nothing else.
async fn start() -> MockServer {
    let mock = MockServer::start().await;
    let give = |at: &str, answer: ResponseTemplate| {
        let at = path(format!("/api/{at}"));
        let mock_answer = Mock::given(method("GET")).and(at).respond_with(answer);
        mock_answer.with_priority(9).mount(&mock)
    };
    give(
        "authentication-check/",
        ResponseTemplate::new(200).set_body_json(json!({"id": 1})),
    )
    .await;
    let status = json!({"netbox-version": "4.7.8"});
    give("status/", ResponseTemplate::new(200).set_body_json(status)).await;
    for list in LISTS {
        if matches!(list, "dcim/regions/" | "dcim/sites/") {
            continue;
        }
        give(list, page(json!([]), None)).await;
    }
    give("dcim/devices/", page(json!([]), None)).await;
    give("virtualization/virtual-machines/", page(json!([]), None)).await;
    let regions = json!([
        {"id": 1, "name": "Europe", "parent": null},
        {"id": 2, "name": "Switzerland", "parent": {"id": 1, "name": "Europe", "_depth": 0}},
        {"id": 3, "name": "Asia", "parent": null},
    ]);
    give("dcim/regions/", page(regions, None)).await;
    let sites = json!([{"id": 1, "name": "Zurich", "region": {"id": 2, "name": "Switzerland"}, "group": null}]);
    give("dcim/sites/", page(sites, None)).await;
    mock
}

/// Only for the family that the address has.
fn ip(family: u8, address: &Value) -> Value {
    match address.as_str() {
        Some(text) if text.contains(':') == (family == 6) => json!({"id": 1, "address": text}),
        _ => Value::Null,
    }
}

fn device(id: u64, name: Value, address: Value) -> Value {
    json!({
        "id": id,
        "name": name,
        "status": {"value": "active", "label": "Active"},
        "primary_ip4": ip(4, &address),
        "primary_ip6": ip(6, &address),
        "device_type": {"id": 5, "model": "X1", "manufacturer": {"id": 6, "name": "Acme"}},
        "role": {"id": 7, "name": "Switch"},
        "platform": null,
        "tenant": null,
        "site": {"id": 1, "name": "Zurich"},
        "location": null,
        "rack": null,
        "tags": [{"id": 8, "name": "lab", "slug": "lab"}],
    })
}

async fn sync(mock: &MockServer) -> Result<Inventory, NetBoxError> {
    netbox()
        .sync(server(mock), TOKEN.into())
        .await
        .map_err(reason)
}

fn names(inventory: &Inventory) -> Vec<&str> {
    inventory.devices.iter().map(|d| d.name.as_str()).collect()
}

#[tokio::test]
async fn reads_all_pages_with_get_only() {
    let mock = start().await;
    let devices = Mock::given(path("/api/dcim/devices/")).and(query_param("start", "0"));
    let next = format!("{}/api/dcim/devices/?start=3&limit=500", mock.uri());
    let first = json!([
        device(1, "a".into(), "10.0.0.1/24".into()),
        device(2, "b".into(), "2001:db8::1/64".into())
    ]);
    devices
        .respond_with(page(first, Some(next)))
        .with_priority(1)
        .mount(&mock)
        .await;
    let devices = Mock::given(path("/api/dcim/devices/")).and(query_param("start", "3"));
    let second = json!([device(3, "c".into(), "10.0.0.3/24".into())]);
    devices
        .respond_with(page(second, None))
        .with_priority(1)
        .mount(&mock)
        .await;
    let vm = json!([{
        "id": 1, "name": "vm-1", "status": {"value": "active"},
        "primary_ip4": {"address": "10.0.0.9/32"}, "site": {"id": 1, "name": "Zurich"},
        "role": null, "platform": null, "tenant": null, "tags": [],
    }]);
    answer(&mock, "virtualization/virtual-machines/", page(vm, None)).await;

    let inventory = sync(&mock).await.unwrap();
    assert_eq!(names(&inventory), ["a", "b", "c", "vm-1"]);
    let hosts: Vec<_> = inventory
        .devices
        .iter()
        .map(|d| d.host(&server(&mock)).unwrap())
        .collect();
    assert_eq!(hosts, ["10.0.0.1", "2001:db8::1", "10.0.0.3", "10.0.0.9"]);
    assert_eq!(inventory.devices[3].kind, "virtual-machine");
    let view = inventory.view(&server(&mock));
    assert_eq!(
        view.summary.devices,
        [(3, "devices".into()), (1, "virtual machine".into())]
    );
    // Europe, Switzerland, Zurich
    assert_eq!(view.summary.groups, 3);

    let requests = mock.received_requests().await.unwrap();
    assert!(requests.len() > 10);
    for request in &requests {
        assert_eq!(request.method.as_str(), "GET", "{}", request.url);
        assert_eq!(request.headers["authorization"], format!("Bearer {TOKEN}"));
        assert!(request.body.is_empty());
    }
    let devices = requests
        .iter()
        .find(|r| r.url.path() == "/api/dcim/devices/")
        .unwrap();
    let query = devices.url.query().unwrap();
    for part in [
        "status=active",
        "has_primary_ip=true",
        "limit=500",
        "fields=id%2Cname",
    ] {
        assert!(query.contains(part), "{query}");
    }
    // Only read when groups without devices are wanted.
    assert!(!requests.iter().any(|r| r.url.path().contains("racks")));
}

#[tokio::test]
async fn both_kinds_of_token() {
    let mock = start().await;
    let old = "0123456789abcdef0123456789abcdef01234567";
    netbox().sync(server(&mock), old.into()).await.unwrap();
    for request in mock.received_requests().await.unwrap() {
        assert_eq!(request.headers["authorization"], format!("Token {old}"));
    }
}

/// The next page is on another host, or this one with another scheme or login.
#[tokio::test]
async fn the_token_stays_on_the_server() {
    let other = MockServer::start().await;
    let mock = start().await;
    let port = mock.address().port();
    for next in [
        format!("{}/api/dcim/devices/?start=3", other.uri()),
        format!("https://127.0.0.1:{port}/api/dcim/devices/?start=3"),
        format!("http://localhost:{port}/api/dcim/devices/?start=3"),
        format!("http://me:pw@127.0.0.1:{port}/api/dcim/devices/?start=3"),
        "nonsense".to_owned(),
    ] {
        let one = json!([device(1, "a".into(), "10.0.0.1/24".into())]);
        mock.reset().await;
        let again = start_on(&mock).await;
        answer(again, "dcim/devices/", page(one, Some(next.clone()))).await;
        let error = sync(&mock).await.unwrap_err();
        assert!(
            matches!(error, NetBoxError::OtherServer { .. }),
            "{next}: {error}"
        );
        assert!(!error.to_string().contains("pw"), "{error}");
        for request in mock.received_requests().await.unwrap() {
            assert!(!request.url.query().unwrap_or_default().contains("start=3"));
        }
    }
    assert!(other.received_requests().await.unwrap().is_empty());
}

/// Only what is needed to get as far as the devices.
async fn start_on(mock: &MockServer) -> &MockServer {
    answer(
        mock,
        "authentication-check/",
        ResponseTemplate::new(200).set_body_json(json!({})),
    )
    .await;
    let status = json!({"netbox-version": "4.7.0"});
    answer(
        mock,
        "status/",
        ResponseTemplate::new(200).set_body_json(status),
    )
    .await;
    for list in LISTS {
        answer(mock, list, page(json!([]), None)).await;
    }
    mock
}

#[tokio::test]
async fn redirects_are_not_followed() {
    let other = MockServer::start().await;
    let mock = start().await;
    let to = format!("{}/api/authentication-check/", other.uri());
    let redirect = ResponseTemplate::new(302).insert_header("location", to.as_str());
    answer(&mock, "authentication-check/", redirect).await;
    let error = sync(&mock).await.unwrap_err();
    assert_eq!(error, NetBoxError::Redirect { to: other.uri() });
    assert!(other.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn token_and_permission_problems_differ() {
    // NetBox answers with 403 to a wrong token.
    for status in [401, 403] {
        let mock = start().await;
        let detail = json!({"detail": "Invalid v2 token"});
        let refused = ResponseTemplate::new(status).set_body_json(detail);
        answer(&mock, "authentication-check/", refused).await;
        let error = sync(&mock).await.unwrap_err();
        assert_eq!(error, NetBoxError::Token("Invalid v2 token".into()));
    }
    // Nothing that contains the token is shown.
    let mock = start().await;
    let detail = json!({"detail": format!("You sent Bearer {TOKEN}")});
    let refused = ResponseTemplate::new(401).set_body_json(detail);
    answer(&mock, "authentication-check/", refused).await;
    assert_eq!(
        sync(&mock).await.unwrap_err(),
        NetBoxError::Token(String::new())
    );

    let mock = start().await;
    let refused = ResponseTemplate::new(403).set_body_json(json!({"detail": "No."}));
    answer(&mock, "dcim/sites/", refused).await;
    let text = sync(&mock).await.unwrap_err().to_string();
    assert_eq!(text, "The API token has no permission to read sites.");

    // What only offers a choice may be missing.
    let mock = start().await;
    for list in ["tenancy/tenants/", "extras/tags/"] {
        answer(&mock, list, ResponseTemplate::new(403)).await;
    }
    let lists = netbox().catalog(server(&mock), TOKEN.into()).await.unwrap();
    assert_eq!(lists.choices("tenant"), None);
    assert_eq!(lists.choices("tag"), None);
    let regions = lists.choices("region").unwrap();
    let regions: Vec<_> = regions.iter().map(|c| (&*c.id, &*c.name)).collect();
    assert_eq!(
        regions,
        [
            ("3", "Asia"),
            ("1", "Europe"),
            ("2", "Europe / Switzerland")
        ]
    );
}

#[tokio::test]
async fn retries_and_gives_up() {
    // Works at the third retry.
    let mock = start().await;
    for status in [429, 500, 503] {
        let busy =
            Mock::given(path("/api/dcim/devices/")).respond_with(ResponseTemplate::new(status));
        busy.up_to_n_times(1).with_priority(1).mount(&mock).await;
    }
    sync(&mock).await.unwrap();

    // 500 on the second page: no partial result, and the stored state stays.
    let folder = tempfile::tempdir().unwrap();
    let cache = folder.path().join("cache");
    let storage = Storage::new(Handle::current(), None, Some(cache.clone()));
    assert_eq!(
        storage.load_inventory(server(&mock).id).await,
        Err(StorageError::NoHome)
    );
    let storage = Storage::new(
        Handle::current(),
        Some(folder.path().into()),
        Some(cache.clone()),
    );
    let mock = start().await;
    let id = server(&mock).id;
    let one = json!([device(1, "a".into(), "10.0.0.1/24".into())]);
    let good = Mock::given(path("/api/dcim/devices/")).respond_with(page(one.clone(), None));
    good.up_to_n_times(1).with_priority(1).mount(&mock).await;
    let state = Arc::new(sync(&mock).await.unwrap());
    storage.save_inventory(id, state.clone()).await.unwrap();
    let file = cache.join(format!("inventory/{id}.json"));
    let mode =
        |path: &std::path::Path| std::fs::metadata(path).unwrap().permissions().mode() & 0o777;
    assert_eq!((mode(&file), mode(file.parent().unwrap())), (0o600, 0o700));

    let next = format!("{}/api/dcim/devices/?start=2", mock.uri());
    let first = Mock::given(path("/api/dcim/devices/")).and(query_param("start", "0"));
    first
        .respond_with(page(one, Some(next)))
        .with_priority(2)
        .mount(&mock)
        .await;
    let second = Mock::given(path("/api/dcim/devices/")).and(query_param("start", "2"));
    let second = second
        .respond_with(ResponseTemplate::new(500))
        .with_priority(2);
    second.expect(4).mount(&mock).await;
    assert_eq!(sync(&mock).await.unwrap_err(), NetBoxError::Busy(500));
    assert_eq!(
        storage.load_inventory(id).await.unwrap().as_ref(),
        Some(&*state)
    );

    // A damaged state is replaced, one from a newer version is not.
    std::fs::write(&file, "{").unwrap();
    assert!(matches!(
        storage.load_inventory(id).await,
        Err(StorageError::Damaged { .. })
    ));
    storage.save_inventory(id, state.clone()).await.unwrap();
    std::fs::write(&file, r#"{"version": 2}"#).unwrap();
    assert!(matches!(
        storage.save_inventory(id, state).await,
        Err(StorageError::Newer { version: 2, .. })
    ));
    storage.remove_inventory(id).await.unwrap();
    assert_eq!(storage.load_inventory(id).await, Ok(None));
}

#[tokio::test]
async fn hostile_and_incomplete_devices() {
    let mock = start().await;
    let long = "x".repeat(5000);
    let devices = json!([
        device(1, Value::Null, "10.0.0.1/24".into()),
        device(2, "a\u{1b}[31m\nb\u{202e}c".into(), "10.0.0.2".into()),
        device(3, "$(reboot); `id`".into(), "-oProxyCommand=x".into()),
        device(4, long.into(), Value::Null),
        // Twice, as when it moves between two pages.
        device(1, "again".into(), "10.0.0.1/24".into()),
    ]);
    answer(&mock, "dcim/devices/", page(devices, None)).await;
    let mut server = server(&mock);
    server.filters.only_with_address = false;
    let inventory = netbox().sync(server.clone(), TOKEN.into()).await.unwrap();
    let names = names(&inventory);
    assert_eq!(names[..3], ["X1 #1", "a[31m bc", "$(reboot); `id`"]);
    assert_eq!(names[3].len(), 200);
    assert_eq!(names.len(), 4);
    let hosts: Vec<_> = inventory.devices.iter().map(|d| d.host(&server)).collect();
    assert_eq!(
        hosts,
        [Some("10.0.0.1".into()), Some("10.0.0.2".into()), None, None]
    );
    // By name, they still have to be usable as a host.
    server.connect_by_name = true;
    assert!(
        inventory.devices[1..3]
            .iter()
            .all(|d| d.host(&server).is_none())
    );
    // With the usual filter, only those with an address are left.
    let inventory = sync(&mock).await.unwrap();
    assert_eq!(inventory.devices.len(), 2);
}

/// What an ignored filter lets through is removed again.
#[tokio::test]
async fn filters_are_applied_twice() {
    let mock = start().await;
    let mut other = device(2, "b".into(), "10.0.0.2/24".into());
    other["tags"] = json!([]);
    let devices = json!([device(1, "a".into(), "10.0.0.1/24".into()), other]);
    answer(&mock, "dcim/devices/", page(devices, None)).await;
    let mut server = server(&mock);
    server.filters = Filters {
        kinds: ["device".into()].into(),
        chosen: [("tag".into(), vec![Choice::new("8", "lab")])].into(),
        ..Filters::default()
    };
    let inventory = netbox().sync(server.clone(), TOKEN.into()).await.unwrap();
    assert_eq!(names(&inventory), ["a"]);
    let requests = mock.received_requests().await.unwrap();
    let asked = |part: &str| requests.iter().any(|r| r.url.as_str().contains(part));
    assert!(asked("tag_id__any=8"));
    assert!(!asked("virtual-machines"));

    // The preview gives the same as the sync.
    let netbox = netbox();
    let lists = Arc::new(netbox.catalog(server.clone(), TOKEN.into()).await.unwrap());
    let preview = netbox
        .preview(server.clone(), TOKEN.into(), lists)
        .await
        .unwrap();
    assert_eq!(
        preview.view(&server).summary,
        inventory.view(&server).summary
    );
}

#[tokio::test]
async fn empty_groups_are_read_when_wanted() {
    let mock = start().await;
    let types = json!([{"id": 9, "model": "Z9", "manufacturer": {"id": 6, "name": "Acme"}}]);
    answer(&mock, "dcim/device-types/", page(types, None)).await;
    let makers = json!([{"id": 6, "name": "Acme"}]);
    answer(&mock, "dcim/manufacturers/", page(makers, None)).await;
    let mut server = server(&mock);
    server.hide_empty = false;
    server.levels = ["manufacturer".into(), "device-type".into()].into();
    let inventory = netbox().sync(server.clone(), TOKEN.into()).await.unwrap();
    assert_eq!(inventory.view(&server).summary.groups, 2);
    // Other levels need no new sync.
    server.levels = ["region".into()].into();
    assert_eq!(inventory.view(&server).summary.groups, 3);
    server.hide_empty = true;
    assert_eq!(inventory.view(&server).summary.groups, 0);
}

#[tokio::test]
async fn two_servers_with_the_same_ids() {
    let folder = tempfile::tempdir().unwrap();
    let storage = Storage::new(
        Handle::current(),
        Some(folder.path().join("config")),
        Some(folder.path().join("cache")),
    );
    let mut servers = Vec::new();
    for name in ["one", "two"] {
        let mock = start().await;
        let devices = json!([device(1, name.into(), "10.0.0.1/24".into())]);
        answer(&mock, "dcim/devices/", page(devices, None)).await;
        let server = Server {
            name: name.into(),
            ..server(&mock)
        };
        let inventory = netbox().sync(server.clone(), TOKEN.into()).await.unwrap();
        storage
            .save_inventory(server.id, inventory.into())
            .await
            .unwrap();
        servers.push(server);
    }
    assert_eq!(storage.load_servers().await, Ok(vec![]));
    storage.save_servers(servers.clone()).await.unwrap();
    assert_eq!(storage.load_servers().await.as_ref(), Ok(&servers));
    for server in &servers {
        let inventory = storage.load_inventory(server.id).await.unwrap().unwrap();
        assert_eq!(names(&inventory), [server.name.as_str()]);
    }
    let text = std::fs::read_to_string(folder.path().join("config/inventories.toml")).unwrap();
    assert!(!text.contains("SECRET"), "{text}");
}

#[tokio::test]
async fn other_answers_are_explained() {
    let old = start().await;
    let status = json!({"netbox-version": "4.6.10"});
    answer(
        &old,
        "status/",
        ResponseTemplate::new(200).set_body_json(status),
    )
    .await;
    let text = sync(&old).await.unwrap_err().to_string();
    assert_eq!(
        text,
        "This NetBox has version 4.6.10. Ropewalk needs 4.7 or newer."
    );

    let nothing = MockServer::start().await;
    assert_eq!(sync(&nothing).await.unwrap_err(), NetBoxError::NotNetBox);

    let page_of_text = start().await;
    let html = ResponseTemplate::new(200).set_body_string("<html>SECRET</html>");
    answer(&page_of_text, "dcim/devices/", html).await;
    assert_eq!(
        sync(&page_of_text).await.unwrap_err(),
        NetBoxError::Unexpected("devices")
    );

    // A page that names itself as the next one.
    let endless = start().await;
    let missing = Mock::given(path("/api/dcim/devices/")).and(query_param_is_missing("nothing"));
    let next = format!("{}/api/dcim/devices/?start=1", endless.uri());
    let one = json!([device(1, "a".into(), "10.0.0.1/24".into())]);
    missing
        .respond_with(page(one, Some(next)))
        .with_priority(1)
        .mount(&endless)
        .await;
    assert_eq!(
        sync(&endless).await.unwrap_err(),
        NetBoxError::Unexpected("devices")
    );

    let gone = Server {
        address: "http://127.0.0.1:1".into(),
        ..server(&nothing)
    };
    let error = netbox().sync(gone, TOKEN.into()).await.unwrap_err();
    assert_eq!(
        reason(error),
        NetBoxError::Unreachable {
            host: "http://127.0.0.1:1".into()
        }
    );
}

#[tokio::test]
async fn too_large_pages_are_refused() {
    let mock = start().await;
    let large = ResponseTemplate::new(200).set_body_bytes(vec![b' '; 50 * 1024 * 1024 + 1]);
    answer(&mock, "dcim/devices/", large).await;
    assert_eq!(sync(&mock).await.unwrap_err(), NetBoxError::TooLarge);
}

#[tokio::test]
async fn certificate_files_are_checked() {
    let mock = start().await;
    let folder = tempfile::tempdir().unwrap();
    let file = folder.path().join("ca.pem");
    std::fs::write(&file, "not a certificate").unwrap();
    for path in [
        file,
        folder.path().join("missing.pem"),
        folder.path().to_owned(),
    ] {
        let mut server = server(&mock);
        server.ca_file = Some(path.to_string_lossy().into_owned());
        let error = netbox().sync(server, TOKEN.into()).await.unwrap_err();
        assert!(matches!(reason(error), NetBoxError::CaFile { .. }));
    }
    assert!(mock.received_requests().await.unwrap().is_empty());
}

#[tokio::test]
async fn no_error_contains_the_token() {
    let mock = start().await;
    answer(
        &mock,
        "status/",
        ResponseTemplate::new(500).set_body_string(TOKEN),
    )
    .await;
    let error = sync(&mock).await.unwrap_err();
    assert!(!format!("{error} {error:?}").contains("SECRET"));
    for bad in ["", "a b", "a\r\nX-Other: 1", "ü"] {
        let error = netbox().sync(server(&mock), bad.into()).await.unwrap_err();
        assert!(!format!("{error:?}").contains("Other"));
        let error = error.downcast_ref::<ServerError>().unwrap();
        assert!(matches!(
            error,
            ServerError::NoToken | ServerError::BadToken
        ));
    }
}

/// NetBox has a setting for this. One small request finds out.
#[tokio::test]
async fn the_preferred_address_is_used() {
    for preferred in ["10.0.0.1/24", "2001:db8::1/64"] {
        let mock = start().await;
        let devices: Vec<_> = (1..=3)
            .map(|id| {
                let mut both = device(id, format!("d{id}").into(), "10.0.0.1/24".into());
                both["primary_ip6"] = json!({"address": "2001:db8::1/64"});
                both
            })
            .collect();
        mock.register(
            Mock::given(path("/api/dcim/devices/"))
                .and(query_param("fields", "id,primary_ip"))
                .and(query_param("id", "1"))
                .respond_with(page(
                    json!([{"id": 1, "primary_ip": {"address": preferred}}]),
                    None,
                ))
                .with_priority(1)
                .expect(1),
        )
        .await;
        answer(&mock, "dcim/devices/", page(devices.into(), None)).await;
        let inventory = sync(&mock).await.unwrap();
        for device in &inventory.devices {
            let host = device.host(&server(&mock)).unwrap();
            assert!(preferred.starts_with(&host), "{host}");
        }
    }
}

#[tokio::test]
async fn the_address_may_end_with_api() {
    let mock = start().await;
    for end in ["/api", "/api/", "/"] {
        let server = Server {
            address: mock.uri() + end,
            ..server(&mock)
        };
        netbox().sync(server, TOKEN.into()).await.unwrap();
    }
    // Only as a whole part of the path.
    let server = Server {
        address: mock.uri() + "/myapi",
        ..server(&mock)
    };
    let error = netbox().sync(server, TOKEN.into()).await.unwrap_err();
    assert_eq!(reason(error), NetBoxError::NotNetBox);
    let requests = mock.received_requests().await.unwrap();
    assert_eq!(
        requests.last().unwrap().url.path(),
        "/myapi/api/authentication-check/"
    );
}
