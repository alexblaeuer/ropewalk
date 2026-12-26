//! Asks GitHub whether there is a newer Ropewalk. It only reads the number of
//! the latest release: nothing is downloaded, installed or told about the user.

use std::time::Duration;

use reqwest::header::ACCEPT;
use reqwest::{StatusCode, redirect};
use thiserror::Error;
use tokio::runtime::Handle;

/// Leaves out drafts and pre-releases.
const LATEST: &str = "https://api.github.com/repos/alexblaeuer/ropewalk/releases/latest";
/// Notes of a release can be long, but not this long.
const MAX_ANSWER: usize = 1024 * 1024;
const MAX_TAG: usize = 40;
const DAY: u64 = 24 * 60 * 60;

#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum ReleaseError {
    #[error("GitHub could not be reached.")]
    Unreachable,
    #[error("GitHub answered with error {0}.")]
    Refused(u16),
    #[error("GitHub answered with something unexpected.")]
    Unexpected,
}

/// Major, minor and patch number, and whether it is final: 1.0.0-rc1 is older
/// than 1.0.0.
type Version = (u64, u64, u64, bool);

fn parse_version(text: &str) -> Option<Version> {
    // Without build metadata, which says nothing about the age.
    let text = text.split('+').next()?;
    let (numbers, is_final) = match text.split_once('-') {
        Some((numbers, _)) => (numbers, false),
        None => (text, true),
    };
    let mut parts = numbers.split('.').map(|part| part.parse().ok());
    let version = (parts.next()??, parts.next()??, parts.next()??, is_final);
    parts.next().is_none().then_some(version)
}

/// The version in the answer, if it is newer than the current one.
fn newer_version(answer: &[u8], current: &str) -> Result<Option<String>, ReleaseError> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
    }
    let release: Release = serde_json::from_slice(answer).map_err(|_| ReleaseError::Unexpected)?;
    let name = release.tag_name.strip_prefix('v');
    let name = name.unwrap_or(&release.tag_name);
    // It is shown to the user.
    let is_plain = |c: char| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '+');
    if name.len() > MAX_TAG || !name.chars().all(is_plain) {
        return Err(ReleaseError::Unexpected);
    }
    let latest = parse_version(name).ok_or(ReleaseError::Unexpected)?;
    let current = parse_version(current).ok_or(ReleaseError::Unexpected)?;
    Ok((latest > current).then(|| name.to_owned()))
}

/// Whether a day has passed, or the clock was set back. In seconds since 1970.
pub fn is_due(last: u64, now: u64) -> bool {
    now < last || now - last >= DAY
}

#[derive(Clone)]
pub struct Releases {
    runtime: Handle,
    /// For tests with a server of their own.
    other: Option<String>,
}

impl Releases {
    pub fn new(runtime: Handle) -> Self {
        Self {
            runtime,
            other: None,
        }
    }

    /// Asks this address instead of GitHub.
    pub fn at(runtime: Handle, address: String) -> Self {
        Self {
            runtime,
            other: Some(address),
        }
    }

    /// The latest version, if it is newer than `current`.
    pub async fn newer_than(&self, current: &'static str) -> Result<Option<String>, ReleaseError> {
        let other = self.other.clone();
        let ask = self.runtime.spawn(async move { ask(other, current).await });
        // An error means that Ropewalk is closing.
        ask.await.unwrap_or(Err(ReleaseError::Unreachable))
    }
}

async fn ask(other: Option<String>, current: &str) -> Result<Option<String>, ReleaseError> {
    let unreachable = |_: reqwest::Error| ReleaseError::Unreachable;
    let http = reqwest::Client::builder()
        // GitHub wants a name. The version is nobody's business.
        .user_agent("Ropewalk")
        // GitHub redirects after a project was renamed.
        .redirect(redirect::Policy::limited(3))
        .https_only(other.is_none())
        .referer(false)
        .no_proxy()
        .timeout(Duration::from_secs(20))
        .build()
        .map_err(unreachable)?;
    let address = other.as_deref().unwrap_or(LATEST);
    let request = http
        .get(address)
        .header(ACCEPT, "application/vnd.github+json");
    let mut response = request.send().await.map_err(unreachable)?;
    match response.status() {
        StatusCode::OK => {}
        // There is no release yet.
        StatusCode::NOT_FOUND => return Ok(None),
        status => return Err(ReleaseError::Refused(status.as_u16())),
    }
    let mut answer = Vec::new();
    while let Some(chunk) = response.chunk().await.map_err(unreachable)? {
        if answer.len() + chunk.len() > MAX_ANSWER {
            return Err(ReleaseError::Unexpected);
        }
        answer.extend_from_slice(&chunk);
    }
    newer_version(&answer, current)
}

#[cfg(test)]
mod tests {
    use wiremock::matchers::method;
    use wiremock::{Mock, MockServer, ResponseTemplate};

    use super::*;

    fn newer(tag: &str, current: &str) -> Option<String> {
        newer_version(format!(r#"{{"tag_name": "{tag}"}}"#).as_bytes(), current).unwrap()
    }

    #[test]
    fn only_newer_versions_count() {
        assert_eq!(newer("v0.2.0", "0.1.0").as_deref(), Some("0.2.0"));
        assert_eq!(newer("0.10.0", "0.9.9").as_deref(), Some("0.10.0"));
        assert_eq!(newer("v1.0.0", "1.0.0-rc1").as_deref(), Some("1.0.0"));
        assert_eq!(newer("v0.1.0", "0.1.0"), None);
        assert_eq!(newer("v0.1.0", "0.2.0"), None);
        assert_eq!(newer("v1.0.0-rc1", "1.0.0"), None);
        assert_eq!(newer("v0.1.0+build", "0.1.0"), None);
    }

    #[test]
    fn strange_answers_are_errors() {
        let long = format!(r#"{{"tag_name": "v9.0.0-{}"}}"#, "x".repeat(MAX_TAG));
        for answer in [
            "",
            "<html>",
            "[]",
            "{}",
            r#"{"tag_name": 1}"#,
            r#"{"tag_name": "nightly"}"#,
            r#"{"tag_name": "v1.0"}"#,
            r#"{"tag_name": "v1.0.0.0"}"#,
            r#"{"tag_name": "v9.0.0-<b>hello</b>"}"#,
            &long,
        ] {
            let result = newer_version(answer.as_bytes(), "0.1.0");
            assert_eq!(result, Err(ReleaseError::Unexpected), "{answer}");
        }
    }

    #[test]
    fn checks_are_a_day_apart() {
        let now = 1_800_000_000;
        assert!(is_due(0, now));
        assert!(!is_due(now - DAY + 1, now));
        assert!(is_due(now - DAY, now));
        assert!(is_due(now + 60, now));
    }

    #[tokio::test]
    async fn asks_without_telling_the_version() {
        let release = |tag: &str| serde_json::json!({ "tag_name": tag, "body": "Notes" });
        let large = "x".repeat(MAX_ANSWER + 1);
        for (answer, expected) in [
            (
                ResponseTemplate::new(200).set_body_json(release("v9.1.0")),
                Ok(Some("9.1.0".to_owned())),
            ),
            (
                ResponseTemplate::new(200).set_body_json(release("v0.0.1")),
                Ok(None),
            ),
            (ResponseTemplate::new(404), Ok(None)),
            (ResponseTemplate::new(403), Err(ReleaseError::Refused(403))),
            (ResponseTemplate::new(500), Err(ReleaseError::Refused(500))),
            (
                ResponseTemplate::new(200).set_body_string(large),
                Err(ReleaseError::Unexpected),
            ),
        ] {
            let mock = MockServer::start().await;
            Mock::given(method("GET"))
                .respond_with(answer)
                .mount(&mock)
                .await;
            let releases = Releases::at(Handle::current(), mock.uri());
            assert_eq!(releases.newer_than("0.1.0").await, expected);
            let requests = mock.received_requests().await.unwrap();
            assert_eq!(requests.len(), 1);
            assert_eq!(requests[0].headers["user-agent"], "Ropewalk");
            assert!(!format!("{:?}", requests[0]).contains("0.1.0"));
        }
        let nobody = Releases::at(Handle::current(), "http://127.0.0.1:1".into());
        let result = nobody.newer_than("0.1.0").await;
        assert_eq!(result, Err(ReleaseError::Unreachable));
    }
}
