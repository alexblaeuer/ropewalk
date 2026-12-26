//! Addresses of servers, and where a token may go.

use url::Url;

use super::ServerError;

/// Always with a slash at the end.
pub(crate) fn parse_address(text: &str) -> Result<Url, ServerError> {
    let text = text.trim();
    if text.is_empty() {
        return Err(ServerError::NoAddress);
    }
    let mut url = Url::parse(text).map_err(|_| ServerError::BadAddress)?;
    let is_clean = matches!(url.scheme(), "https" | "http")
        && url.has_host()
        && url.username().is_empty()
        && url.password().is_none()
        && url.query().is_none()
        && url.fragment().is_none();
    if !is_clean {
        return Err(ServerError::BadAddress);
    }
    let path = url.path().trim_end_matches('/');
    let path = format!("{path}/");
    url.set_path(&path);
    Ok(url)
}

/// How an address is saved, or what is wrong with it.
pub fn tidy_address(text: &str) -> Result<String, ServerError> {
    let url = parse_address(text)?;
    Ok(url.as_str().trim_end_matches('/').to_owned())
}

/// Whether the token could be read on the network.
pub fn is_unencrypted(address: &str) -> bool {
    parse_address(address).is_ok_and(|url| url.scheme() == "http")
}

/// Whether both addresses have the same scheme, host and port. A saved token
/// must not go anywhere else.
pub fn is_same_server(a: &str, b: &str) -> bool {
    match (parse_address(a), parse_address(b)) {
        (Ok(a), Ok(b)) => a.origin() == b.origin(),
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses() {
        let ok = |text: &str| tidy_address(text).unwrap();
        assert_eq!(
            ok(" https://inventory.example.net "),
            "https://inventory.example.net"
        );
        assert_eq!(
            ok("https://n.example/inventory/"),
            "https://n.example/inventory"
        );
        assert_eq!(ok("http://10.0.0.1:8000/"), "http://10.0.0.1:8000");
        assert_eq!(ok("HTTPS://N.example:443"), "https://n.example");
        assert_eq!(tidy_address(""), Err(ServerError::NoAddress));
        for bad in [
            "inventory.example.net",
            "ftp://n.example",
            "https://",
            "https://me:pw@n.example",
            "https://n.example/?a=b",
            "https://n.example/#x",
            "file:///etc/passwd",
        ] {
            assert_eq!(tidy_address(bad), Err(ServerError::BadAddress), "{bad}");
        }
        assert!(is_unencrypted("http://n.example"));
        assert!(!is_unencrypted("https://n.example"));
        assert!(is_same_server(
            "https://n.example/a",
            "https://n.example:443/b"
        ));
        for other in [
            "http://n.example",
            "https://n.example:8443",
            "https://m.example",
        ] {
            assert!(!is_same_server("https://n.example", other));
        }
    }
}
