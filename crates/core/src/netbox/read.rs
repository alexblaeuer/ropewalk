//! Reading everything that is needed from a NetBox server.

use std::collections::BTreeMap;
use std::net::IpAddr;

use serde::Deserialize;
use serde::de::DeserializeOwned;

use super::client::Client;
use super::{DEVICE, NetBoxError, STATUS, TAG, VIRTUAL, query};
use crate::inventory::{
    Catalog, Choice, Device, Found, Group, Groups, MAX_NAME, Server, Shape, clean_line,
};

const OLDEST: (u32, u32) = (4, 7);
const PER_PAGE: &str = "500";
const MAX_OBJECTS: usize = 100_000;

// What NetBox sends. Only the fields that are asked for.

#[derive(Deserialize)]
struct Status {
    #[serde(rename = "netbox-version")]
    version: String,
}

#[derive(Deserialize)]
struct Page<T> {
    next: Option<String>,
    results: Vec<T>,
}

/// A reference to another object.
#[derive(Deserialize)]
struct Link {
    id: u64,
    name: Option<String>,
    /// Device types have this instead of a name.
    model: Option<String>,
    manufacturer: Option<Box<Link>>,
}

#[derive(Deserialize)]
struct GroupRow {
    id: u64,
    name: Option<String>,
    model: Option<String>,
    parent: Option<Link>,
    region: Option<Link>,
    /// The site group of a site. For others it has another meaning and is not
    /// asked for.
    group: Option<Link>,
    site: Option<Link>,
    location: Option<Link>,
    manufacturer: Option<Link>,
}

#[derive(Deserialize)]
struct DeviceRow {
    id: u64,
    name: Option<String>,
    status: Option<StatusValue>,
    primary_ip4: Option<Address>,
    primary_ip6: Option<Address>,
    device_type: Option<Link>,
    role: Option<Link>,
    platform: Option<Link>,
    tenant: Option<Link>,
    site: Option<Link>,
    location: Option<Link>,
    rack: Option<Link>,
    #[serde(default)]
    tags: Vec<Link>,
}

#[derive(Deserialize)]
struct StatusValue {
    value: String,
}

#[derive(Deserialize)]
struct Address {
    address: String,
}

/// The one that NetBox prefers.
#[derive(Deserialize)]
struct PrimaryRow {
    primary_ip: Option<Address>,
}

impl Address {
    fn read(&self) -> Option<IpAddr> {
        let address = self
            .address
            .split_once('/')
            .map_or(&*self.address, |(ip, _)| ip);
        address.parse().ok()
    }
}

struct List {
    level: &'static str,
    path: &'static str,
    fields: &'static str,
    what: &'static str,
    /// Without it, places or nested filters would be wrong.
    needed: bool,
}

const LISTS: [List; 10] = {
    const fn list(
        level: &'static str,
        path: &'static str,
        fields: &'static str,
        what: &'static str,
        needed: bool,
    ) -> List {
        List {
            level,
            path,
            fields,
            what,
            needed,
        }
    }
    [
        list("region", "dcim/regions/", "id,name,parent", "regions", true),
        list(
            "site-group",
            "dcim/site-groups/",
            "id,name,parent",
            "site groups",
            true,
        ),
        list("site", "dcim/sites/", "id,name,region,group", "sites", true),
        list(
            "location",
            "dcim/locations/",
            "id,name,parent,site",
            "locations",
            true,
        ),
        list(
            "role",
            "dcim/device-roles/",
            "id,name,parent",
            "device roles",
            true,
        ),
        list(
            "platform",
            "dcim/platforms/",
            "id,name,parent",
            "platforms",
            true,
        ),
        list(
            "rack",
            "dcim/racks/",
            "id,name,site,location",
            "racks",
            false,
        ),
        list(
            "manufacturer",
            "dcim/manufacturers/",
            "id,name",
            "manufacturers",
            false,
        ),
        list(
            "device-type",
            "dcim/device-types/",
            "id,model,manufacturer",
            "device types",
            false,
        ),
        list("tenant", "tenancy/tenants/", "id,name", "tenants", false),
    ]
};

// Not `primary_ip`: NetBox looks it up for each device on its own, which takes
// many times longer than everything else together.
const DEVICE_FIELDS: &str = "id,name,status,primary_ip4,primary_ip6,device_type,role,platform,\
                             tenant,site,location,rack,tags";
const VM_FIELDS: &str = "id,name,status,primary_ip4,primary_ip6,role,platform,tenant,site,tags";

fn name_of(name: Option<&str>, id: u64) -> String {
    let name = clean_line(name.unwrap_or_default(), MAX_NAME);
    if name.is_empty() {
        format!("#{id}")
    } else {
        name
    }
}

impl Link {
    fn name(&self) -> String {
        name_of(self.name.as_deref().or(self.model.as_deref()), self.id)
    }
}

impl GroupRow {
    fn read(self) -> (String, Group) {
        let inside = [
            ("region", self.region),
            ("site-group", self.group),
            ("site", self.site),
            ("location", self.location),
            ("manufacturer", self.manufacturer),
        ];
        let group = Group {
            name: name_of(self.name.as_deref().or(self.model.as_deref()), self.id),
            parent: self.parent.map(|parent| parent.id.to_string()),
            inside: inside
                .into_iter()
                .filter_map(|(level, link)| Some((level.to_owned(), link?.id.to_string())))
                .collect(),
        };
        (self.id.to_string(), group)
    }
}

impl DeviceRow {
    /// Also adds groups that were not in the lists.
    fn read(self, kind: &str, groups: &mut Groups, prefers_ipv4: bool) -> Device {
        let type_name = self.device_type.as_ref().map(Link::name);
        let name = clean_line(self.name.as_deref().unwrap_or_default(), MAX_NAME);
        let name = if name.is_empty() {
            let kind = if kind == DEVICE {
                "Device"
            } else {
                "Virtual machine"
            };
            format!("{} #{}", type_name.as_deref().unwrap_or(kind), self.id)
        } else {
            name
        };
        let mut places = BTreeMap::new();
        let maker = self
            .device_type
            .as_ref()
            .and_then(|t| t.manufacturer.as_deref());
        for (level, link) in [
            ("site", &self.site),
            ("location", &self.location),
            ("rack", &self.rack),
            ("role", &self.role),
            ("device-type", &self.device_type),
            ("platform", &self.platform),
            ("tenant", &self.tenant),
        ]
        .into_iter()
        .filter_map(|(level, link)| Some((level, link.as_ref()?)))
        .chain(maker.map(|link| ("manufacturer", link)))
        {
            places.insert(level.to_owned(), link.id.to_string());
            let known = groups.0.entry(level.to_owned()).or_default();
            known.entry(link.id.to_string()).or_insert_with(|| Group {
                name: link.name(),
                ..Group::default()
            });
        }
        groups.complete(&mut places);
        let [ipv4, ipv6] =
            [&self.primary_ip4, &self.primary_ip6].map(|ip| ip.as_ref().and_then(Address::read));
        let address = if prefers_ipv4 {
            ipv4.or(ipv6)
        } else {
            ipv6.or(ipv4)
        };
        let status = self.status.map(|status| status.value);
        let tags = self.tags.into_iter().map(|tag| tag.id.to_string());
        let labels = [
            (STATUS.to_owned(), status.into_iter().collect()),
            (TAG.to_owned(), tags.collect()),
        ];
        Device {
            kind: kind.to_owned(),
            id: self.id.to_string(),
            name,
            address,
            places,
            labels: labels.into(),
        }
    }
}

/// Parsing a large page takes a while, so it does not run between sessions.
async fn parse<T: DeserializeOwned + Send + 'static>(
    body: Vec<u8>,
    what: &'static str,
) -> Result<T, NetBoxError> {
    // The error could quote the content, so it is dropped.
    tokio::task::spawn_blocking(move || serde_json::from_slice(&body).ok())
        .await
        .ok()
        .flatten()
        .ok_or(NetBoxError::Unexpected(what))
}

/// The first two numbers, for example from "4.7.8-Docker".
fn version_numbers(version: &str) -> Option<(u32, u32)> {
    let mut parts = version.trim_start_matches('v').split(['.', '-', '+']);
    Some((parts.next()?.parse().ok()?, parts.next()?.parse().ok()?))
}

impl Client {
    async fn check(&self) -> Result<String, NetBoxError> {
        // First the token: without a valid one, the version may be hidden.
        self.check_token().await?;
        let body = self.get(&self.url("status/", &[]), "the version").await?;
        let status: Status = parse(body, "the version")
            .await
            .map_err(|_| NetBoxError::NotNetBox)?;
        let version = clean_line(&status.version, 40);
        let numbers = version_numbers(&version).ok_or(NetBoxError::NotNetBox)?;
        if numbers < OLDEST {
            return Err(NetBoxError::TooOld {
                version,
                needed: format!("{}.{}", OLDEST.0, OLDEST.1),
            });
        }
        Ok(version)
    }

    /// Reads all pages. They are asked for by ID and not by number, so that
    /// nothing is left out when something is deleted meanwhile.
    async fn all<T: DeserializeOwned + Send + 'static>(
        &self,
        path: &str,
        fields: &str,
        mut query: Vec<(&'static str, String)>,
        what: &'static str,
    ) -> Result<Vec<T>, NetBoxError> {
        query.push(("fields", fields.to_owned()));
        query.push(("limit", PER_PAGE.to_owned()));
        query.push(("start", "0".to_owned()));
        let mut url = self.url(path, &query);
        let mut all = Vec::new();
        loop {
            let page: Page<T> = parse(self.get(&url, what).await?, what).await?;
            let is_empty = page.results.is_empty();
            all.extend(page.results);
            if all.len() > MAX_OBJECTS {
                return Err(NetBoxError::TooLarge);
            }
            let Some(next) = page.next else {
                return Ok(all);
            };
            let next = self.next(&next)?;
            // It would never end.
            if is_empty || next == url {
                return Err(NetBoxError::Unexpected(what));
            }
            url = next;
        }
    }

    pub(super) async fn catalog(
        &self,
        shape: Shape,
        everything: bool,
    ) -> Result<Catalog, NetBoxError> {
        let mut catalog = Catalog {
            version: self.check().await?,
            shape,
            ..Catalog::default()
        };
        for list in LISTS {
            if !list.needed && !everything {
                continue;
            }
            let fields = list.fields;
            let rows = self.all::<GroupRow>(list.path, fields, vec![], list.what);
            match rows.await {
                Ok(rows) => {
                    let groups = rows.into_iter().map(GroupRow::read).collect();
                    catalog.groups.0.insert(list.level.to_owned(), groups);
                }
                Err(NetBoxError::Permission { .. }) if !list.needed => {
                    // Its filter has the same key, if there is one.
                    catalog.missing.insert(list.level.to_owned());
                }
                Err(error) => return Err(error),
            }
        }
        if everything {
            let tags = self.all::<Link>("extras/tags/", "id,name", vec![], "tags");
            match tags.await {
                Ok(tags) => {
                    let tags = tags.into_iter();
                    let tags = tags.map(|tag| Choice::new(tag.id.to_string(), tag.name()));
                    catalog.labels.insert(TAG.to_owned(), tags.collect());
                }
                Err(NetBoxError::Permission { .. }) => {
                    catalog.missing.insert(TAG.to_owned());
                }
                Err(error) => return Err(error),
            }
        }
        Ok(catalog)
    }

    /// Which address is the primary one if there are two. This is a setting of
    /// the whole server, so one device tells it.
    async fn prefers_ipv4(
        &self,
        path: &str,
        id: u64,
        what: &'static str,
    ) -> Result<Option<bool>, NetBoxError> {
        let query = vec![("id", id.to_string())];
        let rows = self
            .all::<PrimaryRow>(path, "id,primary_ip", query, what)
            .await?;
        let address = rows.first().and_then(|row| row.primary_ip.as_ref()?.read());
        Ok(address.map(|address| address.is_ipv4()))
    }

    pub(super) async fn devices(
        &self,
        server: &Server,
        catalog: &Catalog,
    ) -> Result<Found, NetBoxError> {
        let mut found = Found {
            groups: catalog.groups.clone(),
            devices: Vec::new(),
        };
        let mut prefers_ipv4 = None;
        for (kind, path, fields, what) in [
            (DEVICE, "dcim/devices/", DEVICE_FIELDS, "devices"),
            (
                VIRTUAL,
                "virtualization/virtual-machines/",
                VM_FIELDS,
                "virtual machines",
            ),
        ] {
            let Some(query) = query(server, kind) else {
                continue;
            };
            let rows = self.all::<DeviceRow>(path, fields, query, what).await?;
            if prefers_ipv4.is_none()
                && let Some(row) = rows
                    .iter()
                    .find(|row| row.primary_ip4.is_some() && row.primary_ip6.is_some())
            {
                prefers_ipv4 = self.prefers_ipv4(path, row.id, what).await?;
            }
            for row in rows {
                let prefers_ipv4 = prefers_ipv4.unwrap_or(false);
                let device = row.read(kind, &mut found.groups, prefers_ipv4);
                found.devices.push(device);
            }
        }
        Ok(found)
    }
}

#[cfg(test)]
mod tests {
    use super::version_numbers;

    #[test]
    fn versions() {
        assert_eq!(version_numbers("4.7.8"), Some((4, 7)));
        assert_eq!(version_numbers("4.10.0-Docker-5.1.2"), Some((4, 10)));
        assert_eq!(version_numbers("5.0-beta1"), Some((5, 0)));
        assert_eq!(version_numbers("latest"), None);
        assert!((4, 6) < super::OLDEST && (4, 10) > super::OLDEST);
    }
}
