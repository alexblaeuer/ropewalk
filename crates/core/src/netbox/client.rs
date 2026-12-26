//! Requests to one NetBox server. This is the only place that sends any, and
//! it only sends `GET`.

use std::error::Error as _;
use std::time::Duration;

use reqwest::header::{ACCEPT, AUTHORIZATION, HeaderMap, HeaderValue, LOCATION, RETRY_AFTER};
use reqwest::{Certificate, StatusCode, redirect};
use secrecy::{ExposeSecret, SecretString};
use thiserror::Error;
use tokio::io::AsyncReadExt;
use url::Url;
use zeroize::Zeroizing;

use crate::inventory::{Access, Server, ServerError, check_token, clean_line, parse_address};
use crate::storage::plain_reason;

pub(super) const MAX_PAGE: usize = 50 * 1024 * 1024;
const MAX_CA_FILE: u64 = 1024 * 1024;
const MAX_ERROR_PAGE: usize = 64 * 1024;
const RETRIES: u32 = 3;
const LONGEST_PAUSE: Duration = Duration::from_secs(30);

/// The texts are shown to the user as they are and never contain the token.
#[derive(Debug, Clone, PartialEq, Eq, Error)]
pub enum NetBoxError {
    #[error("{0}")]
    Server(#[from] ServerError),
    #[error("The certificate file {path} cannot be used: {reason}.")]
    CaFile { path: String, reason: String },
    #[error("{host} could not be reached. Check the address and the network.")]
    Unreachable { host: String },
    #[error("{host} did not answer in time.")]
    Timeout { host: String },
    #[error(
        "The certificate of {host} is not trusted. If it comes from your own certificate \
         authority, choose its file."
    )]
    Certificate { host: String },
    #[error("The connection to {host} broke off.")]
    Broken { host: String },
    #[error(
        "The server redirects to {to}. Ropewalk does not follow this. If that is the right \
         address, enter it."
    )]
    Redirect { to: String },
    #[error("There is no NetBox at this address.")]
    NotNetBox,
    #[error("This NetBox has version {version}. Ropewalk needs {needed} or newer.")]
    TooOld { version: String, needed: String },
    #[error("NetBox does not accept the API token{}", because(.0))]
    Token(String),
    #[error("The API token has no permission to read {what}.")]
    Permission { what: &'static str, reason: String },
    #[error("NetBox refused the request for {what}{}", because(.reason))]
    Refused { what: &'static str, reason: String },
    #[error("NetBox has a problem at the moment (error {0}). Try again later.")]
    Busy(u16),
    #[error("NetBox answered the request for {0} with something unexpected.")]
    Unexpected(&'static str),
    #[error("The answer of NetBox is too large.")]
    TooLarge,
    #[error(
        "NetBox gave {given} as the address of the next page, which is not on {expected}. \
         Ropewalk does not send the token there. Check the address, or the settings of the \
         proxy in front of NetBox."
    )]
    OtherServer { given: String, expected: String },
}

fn because(text: &str) -> String {
    match text {
        "" => ".".into(),
        text => format!(": {text}."),
    }
}

pub(super) struct Client {
    http: reqwest::Client,
    base: Url,
    token: SecretString,
    /// Before the first retry. It doubles each time.
    pause: Duration,
}

async fn read_ca_file(path: &str) -> Result<Vec<Certificate>, NetBoxError> {
    let bad = |reason: String| NetBoxError::CaFile {
        path: path.to_owned(),
        reason,
    };
    let io = |error: std::io::Error| bad(plain_reason(&error));
    let is_file = tokio::fs::metadata(path).await.map_err(io)?.is_file();
    if !is_file {
        return Err(bad("it is not a file".into()));
    }
    let file = tokio::fs::File::open(path).await.map_err(io)?;
    let mut bytes = Vec::new();
    file.take(MAX_CA_FILE + 1)
        .read_to_end(&mut bytes)
        .await
        .map_err(io)?;
    if bytes.len() as u64 > MAX_CA_FILE {
        return Err(bad("it is too large".into()));
    }
    let found = Certificate::from_pem_bundle(&bytes).unwrap_or_default();
    if found.is_empty() {
        return Err(bad("it contains no certificate in PEM format".into()));
    }
    Ok(found)
}

/// The address of NetBox itself, with a slash at the end.
pub(super) fn base(server: &Server) -> Result<Url, ServerError> {
    let mut base = parse_address(&server.address)?;
    // The address may have been copied from a request.
    let path = base.path().strip_suffix("api/").map(str::to_owned);
    if let Some(path) = path.filter(|path| path.ends_with('/')) {
        base.set_path(&path);
    }
    Ok(base)
}

impl Client {
    pub async fn new(access: &Access) -> Result<Self, NetBoxError> {
        let base = base(&access.server)?;
        let ca_file = access.server.ca_file.as_deref();
        check_token(&access.token)?;
        let mut builder = reqwest::Client::builder()
            .user_agent("Ropewalk")
            .redirect(redirect::Policy::none())
            .referer(false)
            // The token goes to the server and to nothing in between.
            .no_proxy()
            .connect_timeout(Duration::from_secs(10))
            .read_timeout(Duration::from_secs(60))
            .timeout(Duration::from_secs(300));
        if let Some(path) = ca_file {
            builder = builder.tls_certs_merge(read_ca_file(path).await?);
        }
        let http = builder.build().map_err(|_| match ca_file {
            Some(path) => NetBoxError::CaFile {
                path: path.to_owned(),
                reason: "it contains a certificate that cannot be used".into(),
            },
            None => NetBoxError::Unreachable {
                host: origin(&base),
            },
        })?;
        Ok(Self {
            http,
            base,
            token: access.token.clone(),
            pause: access.pause,
        })
    }

    /// `path` is below `api/`.
    pub fn url(&self, path: &str, query: &[(&str, String)]) -> Url {
        let mut url = self.base.clone();
        url.set_path(&format!("{}api/{path}", self.base.path()));
        if !query.is_empty() {
            url.query_pairs_mut().extend_pairs(query);
        }
        url
    }

    /// The address of the next page, if it is on the same server.
    pub fn next(&self, text: &str) -> Result<Url, NetBoxError> {
        let other = |given: String| NetBoxError::OtherServer {
            given,
            expected: origin(&self.base),
        };
        let url = Url::parse(text).map_err(|_| other("something else".into()))?;
        let has_login = !url.username().is_empty() || url.password().is_some();
        if url.origin() != self.base.origin() || has_login {
            return Err(other(clean_line(&origin(&url), 200)));
        }
        Ok(url)
    }

    fn headers(&self) -> Result<HeaderMap, NetBoxError> {
        let token = self.token.expose_secret();
        let kind = if token.starts_with("nbt_") {
            "Bearer"
        } else {
            "Token"
        };
        let text = Zeroizing::new(format!("{kind} {token}"));
        let mut value = HeaderValue::from_str(&text).map_err(|_| ServerError::BadToken)?;
        value.set_sensitive(true);
        let mut headers = HeaderMap::new();
        headers.insert(AUTHORIZATION, value);
        headers.insert(ACCEPT, HeaderValue::from_static("application/json"));
        Ok(headers)
    }

    /// Reads one page. `what` is for messages.
    pub async fn get(&self, url: &Url, what: &'static str) -> Result<Vec<u8>, NetBoxError> {
        // Checked again here, so that no caller can send the token elsewhere.
        if url.origin() != self.base.origin() {
            return Err(NetBoxError::OtherServer {
                given: clean_line(&origin(url), 200),
                expected: origin(&self.base),
            });
        }
        let mut pause = self.pause;
        let mut left = RETRIES;
        loop {
            let request = self.http.get(url.clone()).headers(self.headers()?);
            let response = request.send().await.map_err(|e| self.explain(&e))?;
            let status = response.status();
            if status.is_success() {
                return self.body(response, MAX_PAGE).await;
            }
            let is_busy = status == StatusCode::TOO_MANY_REQUESTS || status.is_server_error();
            if !is_busy {
                return Err(self.refusal(response, what).await);
            }
            if left == 0 {
                return Err(NetBoxError::Busy(status.as_u16()));
            }
            left -= 1;
            let asked = response.headers().get(RETRY_AFTER);
            let asked = asked
                .and_then(|value| value.to_str().ok()?.trim().parse().ok())
                .map_or(Duration::ZERO, Duration::from_secs);
            tokio::time::sleep(pause.max(asked).min(LONGEST_PAUSE)).await;
            pause *= 2;
        }
    }

    async fn body(
        &self,
        mut response: reqwest::Response,
        limit: usize,
    ) -> Result<Vec<u8>, NetBoxError> {
        let announced = response.content_length().unwrap_or(0);
        if announced > limit as u64 {
            return Err(NetBoxError::TooLarge);
        }
        let mut body = Vec::with_capacity(announced as usize);
        while let Some(chunk) = response.chunk().await.map_err(|e| self.explain(&e))? {
            if body.len() + chunk.len() > limit {
                return Err(NetBoxError::TooLarge);
            }
            body.extend_from_slice(&chunk);
        }
        Ok(body)
    }

    async fn refusal(&self, response: reqwest::Response, what: &'static str) -> NetBoxError {
        let status = response.status();
        if status.is_redirection() {
            let to = response.headers().get(LOCATION);
            let to = to.and_then(|to| response.url().join(to.to_str().ok()?).ok());
            return NetBoxError::Redirect {
                to: to.map_or("another address".into(), |to| clean_line(&origin(&to), 200)),
            };
        }
        let body = self.body(response, MAX_ERROR_PAGE).await;
        let reason = self.detail(&body.unwrap_or_default());
        match status {
            StatusCode::UNAUTHORIZED => NetBoxError::Token(reason),
            StatusCode::FORBIDDEN => NetBoxError::Permission { what, reason },
            StatusCode::NOT_FOUND => NetBoxError::NotNetBox,
            _ => NetBoxError::Refused { what, reason },
        }
    }

    /// What NetBox says about an error.
    fn detail(&self, body: &[u8]) -> String {
        #[derive(serde::Deserialize)]
        struct Detail {
            detail: String,
        }
        let Ok(Detail { detail }) = serde_json::from_slice(body) else {
            return String::new();
        };
        // Whatever answers here could send the token back.
        if detail.contains(self.token.expose_secret()) {
            return String::new();
        }
        clean_line(&detail, 200).trim_end_matches('.').to_owned()
    }

    /// Whether the token is accepted. NetBox answers with 403 also if it is
    /// not, so only this request can tell this from a missing permission.
    pub async fn check_token(&self) -> Result<(), NetBoxError> {
        let url = self.url("authentication-check/", &[]);
        match self.get(&url, "your own user").await {
            Ok(_) => Ok(()),
            Err(NetBoxError::Permission { reason, .. }) => Err(NetBoxError::Token(reason)),
            Err(error) => Err(error),
        }
    }

    /// The text of the error itself is not used: it contains the address with
    /// all filters.
    fn explain(&self, error: &reqwest::Error) -> NetBoxError {
        let host = origin(&self.base);
        if error.is_timeout() {
            return NetBoxError::Timeout { host };
        }
        let mut source = error.source();
        while let Some(cause) = source {
            if cause.to_string().contains("certificate") {
                return NetBoxError::Certificate { host };
            }
            source = cause.source();
        }
        if error.is_connect() {
            NetBoxError::Unreachable { host }
        } else {
            NetBoxError::Broken { host }
        }
    }
}

fn origin(url: &Url) -> String {
    url.origin().ascii_serialization()
}
