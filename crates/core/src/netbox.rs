//! NetBox as a [`Source`]. Only this part knows how NetBox works.

mod client;
mod read;

use std::sync::Arc;

use crate::inventory::{
    Access, Answer, Catalog, Choice, Device, Filter, Found, Kind, Level, Server, Shape, Source,
};
use client::Client;

pub use client::NetBoxError;

const DEVICE: &str = "device";
const VIRTUAL: &str = "virtual-machine";

/// A filter that is no level.
const STATUS: &str = "status";
const TAG: &str = "tag";

/// Key, name, whether it is shown nested, the levels around it that are known
/// without a device, and the one that is needed to tell its groups apart.
/// Roles and platforms are nested in NetBox as well, but shown flat.
type LevelRow = (
    &'static str,
    &'static str,
    bool,
    &'static [&'static str],
    Option<&'static str>,
);

const LEVELS: [LevelRow; 10] = [
    ("region", "Region", true, &[], None),
    ("site-group", "Site group", true, &[], None),
    ("site", "Site", false, &["region", "site-group"], None),
    (
        "location",
        "Location",
        true,
        &["region", "site-group", "site"],
        Some("site"),
    ),
    (
        "rack",
        "Rack",
        false,
        &["region", "site-group", "site", "location"],
        None,
    ),
    ("role", "Role", false, &[], None),
    ("manufacturer", "Manufacturer", false, &[], None),
    (
        "device-type",
        "Device type",
        false,
        &["manufacturer"],
        Some("manufacturer"),
    ),
    ("platform", "Platform", false, &[], None),
    ("tenant", "Tenant", false, &[], None),
];

/// Key, name and parameter. All but the status and the tags have the key of
/// their level.
const FILTERS: [(&str, &str, &str); 11] = [
    (STATUS, "Status", "status"),
    ("role", "Roles", "role_id"),
    ("device-type", "Device types", "device_type_id"),
    ("manufacturer", "Manufacturers", "manufacturer_id"),
    ("platform", "Platforms", "platform_id"),
    ("region", "Regions", "region_id"),
    ("site-group", "Site groups", "site_group_id"),
    ("site", "Sites", "site_id"),
    ("location", "Locations", "location_id"),
    ("tenant", "Tenants", "tenant_id"),
    // Without "any", all of the tags would have to match.
    (TAG, "Tags", "tag_id__any"),
];

/// Virtual machines do not have these, so they are not limited by them.
const FOR_DEVICES_ONLY: [&str; 3] = ["device-type", "manufacturer", "location"];

/// The standard ones of NetBox.
const STATES: [(&str, &str); 8] = [
    ("active", "Active"),
    ("planned", "Planned"),
    ("staged", "Staged"),
    ("offline", "Offline"),
    ("failed", "Failed"),
    ("inventory", "Inventory"),
    ("decommissioning", "Decommissioning"),
    ("paused", "Paused"),
];

/// NetBox refuses a request with a status that this kind does not have.
fn has_state(kind: &str, state: &str) -> bool {
    match state {
        "inventory" => kind == DEVICE,
        "paused" => kind == VIRTUAL,
        _ => true,
    }
}

/// The parameters of a request, or `None` if nothing can match.
fn query(server: &Server, kind: &str) -> Option<Vec<(&'static str, String)>> {
    let filters = &server.filters;
    if !filters.has_kind(kind) {
        return None;
    }
    let mut query = Vec::new();
    if filters.only_with_address {
        query.push(("has_primary_ip", "true".to_owned()));
    }
    for (key, _, parameter) in FILTERS {
        let chosen = filters.chosen.get(key).map_or(&[][..], Vec::as_slice);
        if kind == VIRTUAL && FOR_DEVICES_ONLY.contains(&key) {
            continue;
        }
        let before = query.len();
        let usable = chosen
            .iter()
            .filter(|choice| key != STATUS || has_state(kind, &choice.id));
        query.extend(usable.map(|choice| (parameter, choice.id.clone())));
        // Must not become "any status".
        if query.len() == before && !chosen.is_empty() {
            return None;
        }
    }
    Some(query)
}

pub struct NetBox;

impl Source for NetBox {
    fn key(&self) -> &'static str {
        "netbox"
    }

    fn name(&self) -> &'static str {
        "NetBox"
    }

    fn new_server(&self) -> Server {
        let mut server = Server::empty(self.key());
        server.levels = ["region", "site", "location"].map(String::from).into();
        let active = vec![Choice::new("active", "Active")];
        server.filters.chosen.insert(STATUS.into(), active);
        server
    }

    fn shape(&self) -> Shape {
        let kind = |key: &str, one: &str| Kind {
            key: key.into(),
            one: one.into(),
            many: format!("{one}s"),
        };
        let levels = LEVELS.map(|(key, name, nested, within, named_in)| Level {
            key: key.into(),
            name: name.into(),
            nested,
            within: within.iter().map(|key| (*key).into()).collect(),
            named_in: named_in.map(Into::into),
        });
        let filters = FILTERS.map(|(key, name, _)| Filter {
            key: key.into(),
            name: name.into(),
            level: (key != STATUS && key != TAG).then(|| key.into()),
            not_for: if FOR_DEVICES_ONLY.contains(&key) {
                vec![VIRTUAL.into()]
            } else {
                vec![]
            },
            fixed: if key == STATUS {
                STATES.map(|(id, name)| Choice::new(id, name)).into()
            } else {
                vec![]
            },
        });
        Shape {
            kinds: vec![kind(DEVICE, "device"), kind(VIRTUAL, "virtual machine")],
            levels: levels.into(),
            filters: filters.into(),
        }
    }

    fn catalog(&self, access: Access, everything: bool) -> Answer<Catalog> {
        let shape = self.shape();
        Box::pin(async move {
            let client = Client::new(&access).await?;
            Ok(client.catalog(shape, everything).await?)
        })
    }

    fn devices(&self, access: Access, catalog: Arc<Catalog>) -> Answer<Found> {
        Box::pin(async move {
            let client = Client::new(&access).await?;
            Ok(client.devices(&access.server, &catalog).await?)
        })
    }

    fn web_page(&self, server: &Server, device: &Device) -> Option<String> {
        let path = match &*device.kind {
            DEVICE => "dcim/devices",
            VIRTUAL => "virtualization/virtual-machines",
            _ => return None,
        };
        let id: u64 = device.id.parse().ok()?;
        let mut url = client::base(server).ok()?;
        url.set_path(&format!("{}{path}/{id}/", url.path()));
        Some(url.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn queries_follow_the_filters() {
        let mut server = NetBox.new_server();
        let chosen = &mut server.filters.chosen;
        let states = chosen.get_mut(STATUS).unwrap();
        states.push(Choice::new("paused", "Paused"));
        for (key, ids) in [
            ("role", &["1", "2"][..]),
            ("device-type", &["3"]),
            (TAG, &["4", "5"]),
        ] {
            let choices = ids.iter().map(|id| Choice::new(*id, "x"));
            chosen.insert(key.into(), choices.collect());
        }
        let text = |kind| {
            let query = query(&server, kind).unwrap();
            let parts: Vec<_> = query.iter().map(|(k, v)| format!("{k}={v}")).collect();
            parts.join("&")
        };
        assert_eq!(
            text(DEVICE),
            "has_primary_ip=true&status=active&role_id=1&role_id=2&device_type_id=3\
             &tag_id__any=4&tag_id__any=5"
        );
        assert_eq!(
            text(VIRTUAL),
            "has_primary_ip=true&status=active&status=paused&role_id=1&role_id=2\
             &tag_id__any=4&tag_id__any=5"
        );
        // No device can be paused, and that must not become "any status".
        let paused = vec![Choice::new("paused", "Paused")];
        server.filters.chosen = [(STATUS.into(), paused)].into();
        assert_eq!(query(&server, DEVICE), None);
        server.filters.only_with_address = false;
        server.filters.chosen.clear();
        assert_eq!(query(&server, DEVICE), Some(vec![]));
        server.filters.kinds = [DEVICE.into()].into();
        assert_eq!(query(&server, VIRTUAL), None);
    }

    #[test]
    fn web_pages() {
        let page = |address: &str, kind: &str, id: &str| {
            let server = Server {
                address: address.into(),
                ..NetBox.new_server()
            };
            let device = Device {
                kind: kind.into(),
                id: id.into(),
                ..Device::default()
            };
            NetBox.web_page(&server, &device)
        };
        assert_eq!(
            page("https://n.example/netbox/api/", DEVICE, "12").as_deref(),
            Some("https://n.example/netbox/dcim/devices/12/")
        );
        assert_eq!(
            page("https://n.example", VIRTUAL, "3").as_deref(),
            Some("https://n.example/virtualization/virtual-machines/3/")
        );
        assert_eq!(page("https://n.example", DEVICE, "../../x"), None);
        assert_eq!(page("https://n.example", "other", "1"), None);
    }

    /// The names that connect the tables are only checked here.
    #[test]
    fn the_shape_fits_together() {
        let shape = NetBox.shape();
        let position = |key: &str| shape.levels.iter().position(|level| level.key == key);
        for (at, level) in shape.levels.iter().enumerate() {
            for outer in level.within.iter().chain(&level.named_in) {
                assert!(position(outer).unwrap() < at, "{outer}");
            }
        }
        for level in shape.filters.iter().filter_map(|f| f.level.as_ref()) {
            assert!(position(level).is_some(), "{level}");
        }
        assert_eq!(shape.check(&NetBox.new_server()), Ok(()));
    }
}
