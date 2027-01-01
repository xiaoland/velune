use super::{PortForwardDirection, RemoteError, Result};
use serde::{Deserialize, Serialize};
use std::net::{Ipv4Addr, Ipv6Addr};
use tokio::net::{TcpListener, TcpStream};
use url::{Host, Url};

/// No hostnames, socket paths or URLs cross the wire. Even a client with a
/// modified UI can only request a loopback socket on the other endpoint.
#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) enum Loopback {
    Localhost,
    V4,
    V6,
}

#[derive(Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase", deny_unknown_fields)]
pub(super) struct Target {
    pub(super) port: u16,
    host: Loopback,
}

fn port(text: &str) -> Option<u16> {
    text.bytes()
        .all(|b| b.is_ascii_digit())
        .then(|| text.parse().ok())
        .flatten()
        .filter(|port| *port != 0)
}

pub(super) fn requested_port(input: &str) -> Result<Option<u16>> {
    let input = input.trim();
    if input.is_empty() {
        Ok(None)
    } else {
        port(input).ok_or(RemoteError::InvalidListenPort).map(Some)
    }
}

impl Target {
    pub(super) fn parse(
        input: &str,
        direction: PortForwardDirection,
    ) -> Result<(Self, Option<Url>)> {
        let input = input.trim();
        if let Some(port) = port(input) {
            return Ok((
                Self {
                    port,
                    host: Loopback::Localhost,
                },
                None,
            ));
        }
        if direction == PortForwardDirection::Reverse {
            return Err(RemoteError::InvalidServicePort);
        }
        let invalid = RemoteError::InvalidForwardTarget;
        if input.chars().any(char::is_control) || input.contains('\\') {
            return Err(invalid);
        }
        let url = Url::parse(input).map_err(|_| invalid)?;
        if !matches!(url.scheme(), "http" | "https")
            || !url.username().is_empty()
            || url.password().is_some()
        {
            return Err(invalid);
        }
        let host = match url.host() {
            Some(Host::Domain("localhost")) => Loopback::Localhost,
            Some(Host::Ipv4(ip)) if ip == Ipv4Addr::LOCALHOST => Loopback::V4,
            Some(Host::Ipv6(ip)) if ip == Ipv6Addr::LOCALHOST => Loopback::V6,
            _ => return Err(invalid),
        };
        let port = url
            .port_or_known_default()
            .filter(|p| *p != 0)
            .ok_or(invalid)?;
        Ok((Self { port, host }, Some(url)))
    }

    pub(super) async fn connect(self) -> std::io::Result<TcpStream> {
        if !matches!(self.host, Loopback::V6) {
            let v4 = TcpStream::connect((Ipv4Addr::LOCALHOST, self.port)).await;
            if matches!(self.host, Loopback::V4) || v4.is_ok() {
                return v4;
            }
        }
        TcpStream::connect((Ipv6Addr::LOCALHOST, self.port)).await
    }
}

pub(super) fn local_url(original: Option<Url>, listen_port: u16) -> Result<String> {
    let Some(mut url) = original else {
        return Ok(format!("http://127.0.0.1:{listen_port}/"));
    };
    url.set_ip_host(Ipv4Addr::LOCALHOST.into())
        .map_err(|_| RemoteError::InvalidForwardTarget)?;
    url.set_port(Some(listen_port))
        .map_err(|_| RemoteError::InvalidForwardTarget)?;
    Ok(url.into())
}

pub(super) async fn listen(requested: Option<u16>, preferred: u16) -> Result<TcpListener> {
    let bind = |port| TcpListener::bind((Ipv4Addr::LOCALHOST, port));
    let listener = match requested {
        Some(0) => return Err(RemoteError::InvalidListenPort),
        Some(port) => bind(port).await,
        None => match bind(preferred).await {
            Ok(listener) => Ok(listener),
            Err(_) => bind(0).await,
        },
    };
    listener.map_err(|_| RemoteError::ListenPortUnavailable)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn web_link_retains_origin_dependent_path_query_and_fragment_locally() {
        for (address, port) in [
            ("localhost:27319", 27319),
            ("[::1]:3000", 3000),
            ("127.0.0.1", 443),
        ] {
            let url = format!("https://{address}/a/a%20b?x=a%2Fb&x=c#k=secret");
            let (target, page) = Target::parse(&url, PortForwardDirection::Forward).unwrap();
            assert_eq!(target.port, port);
            assert_eq!(
                local_url(page, 8100).unwrap(),
                "https://127.0.0.1:8100/a/a%20b?x=a%2Fb&x=c#k=secret"
            );
            assert!(!serde_json::to_string(&target).unwrap().contains("secret"));
        }
    }

    #[test]
    fn target_input_cannot_select_an_external_address_or_an_invalid_port() {
        for invalid in [
            "0",
            "65536",
            "+80",
            "",
            "-1",
            "192.168.1.1:80",
            "http://localhost:0/",
            "ftp://localhost",
            "https://localhost.evil",
            "http://localhost@elsewhere/",
            "http://token@localhost",
            "http://127.0.0.2",
            "http://[::]",
            "http://0.0.0.0",
            "http://10.0.2.2:8000",
            "file:///tmp/index.html",
            "javascript:alert(1)",
        ] {
            assert!(
                matches!(
                    Target::parse(invalid, PortForwardDirection::Forward),
                    Err(RemoteError::InvalidForwardTarget)
                ),
                "{invalid}"
            );
        }
        assert!(matches!(
            Target::parse(
                "http://localhost:3000/private",
                PortForwardDirection::Reverse
            ),
            Err(RemoteError::InvalidServicePort)
        ));
        assert_eq!(requested_port("   ").unwrap(), None);
        assert_eq!(requested_port(" 65535 ").unwrap(), Some(65535));
        for invalid in ["0", "-1", "+80", "123:80", "65536"] {
            assert_eq!(requested_port(invalid), Err(RemoteError::InvalidListenPort));
        }
    }
}
