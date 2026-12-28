//! Opt-in, trusted subdomain gateways. Resolve before the first request so
//! redirects, relative references and script origins use the real HTTP URL.
use cid::{multibase::Base, Cid};
use std::sync::OnceLock;

struct Gateway {
    scheme: String,
    host: String,
    authority: String,
}

fn dns_name(name: &str) -> bool {
    name.len() <= 253
        && name.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && !label.starts_with('-')
                && !label.ends_with('-')
                && label
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b == b'-')
        })
}

impl Gateway {
    fn parse(value: &str) -> Option<Self> {
        let (scheme, authority) = value.strip_suffix('/').unwrap_or(value).split_once("://")?;
        let (host, port) = authority.split_once(':').unwrap_or((authority, ""));
        if !dns_name(host)
            || !(host == "localhost" || host.contains('.'))
            || !(scheme == "https" || scheme == "http" && host == "localhost")
            || authority.contains(':') && port.parse::<u16>().ok()? == 0
            || !port.bytes().all(|b| b.is_ascii_digit())
        {
            return None;
        }
        let url = wurl::Url::parse(value).ok()?;
        if !url.hostname().eq_ignore_ascii_case(host) || host.parse::<std::net::IpAddr>().is_ok() {
            return None;
        }
        Some(Self {
            scheme: scheme.into(),
            host: url.hostname(),
            authority: url.host_str(),
        })
    }

    fn url(&self, prefix: &str, suffix: &str) -> Option<String> {
        if prefix.len() + 1 + self.host.len() > 253 {
            return None;
        }
        let slash = if suffix.starts_with('/') { "" } else { "/" };
        Some(format!(
            "{}://{prefix}.{}{slash}{suffix}",
            self.scheme, self.authority
        ))
    }
}

struct Gateways {
    ipfs: Option<Gateway>,
    ens: Option<Gateway>,
}

fn configured() -> &'static Gateways {
    static CONFIG: OnceLock<Gateways> = OnceLock::new();
    CONFIG.get_or_init(|| {
        let read = |name| Gateway::parse(&std::env::var(name).ok()?);
        Gateways {
            ipfs: read("BROWSER_IPFS_GATEWAY"),
            ens: read("BROWSER_ENS_GATEWAY"),
        }
    })
}

// A gateway's tenants must never set or receive parent-domain cookies.
pub(super) fn tenant(host: &str) -> bool {
    let config = configured();
    let host = host.trim_end_matches('.');
    let below = |gateway: &Gateway| {
        host.strip_suffix(&gateway.host)
            .and_then(|s| s.strip_suffix('.'))
    };
    config.ens.as_ref().and_then(below).is_some()
        || config
            .ipfs
            .as_ref()
            .and_then(below)
            .is_some_and(|prefix| prefix.ends_with(".ipfs") || prefix.ends_with(".ipns"))
}

// https://specs.ipfs.tech/http-gateways/subdomain-gateway/
pub(super) fn label(name: &str, ipns: bool) -> Option<String> {
    if ipns && name.contains('.') && dns_name(name) {
        let label = name
            .to_ascii_lowercase()
            .replace('-', "--")
            .replace('.', "-");
        return (label.len() <= 63).then_some(label);
    }
    if !name.is_ascii() || name.len() > 128 || !name.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return None;
    }
    let id = name.parse::<Cid>().ok()?;
    // Reject trailing bytes and non-canonical encodings rather than silently
    // aliasing a malformed identifier to a different site's origin.
    let input_base = if id.version() == cid::Version::V0 {
        Base::Base58Btc
    } else {
        Base::from_code(name.chars().next()?).ok()?
    };
    if id.to_string_of_base(input_base).ok()? != name {
        return None;
    }
    let id = id.into_v1().ok()?;
    let base = if ipns {
        // IPNS keys use the libp2p-key multicodec.
        if id.codec() != 0x72 {
            return None;
        }
        Base::Base36Lower
    } else {
        Base::Base32Lower
    };
    let label = id.to_string_of_base(base).ok()?;
    (label.len() <= 63).then_some(label)
}

impl Gateways {
    fn resolve(&self, input: &str) -> Result<Option<GatewayAddress>, ()> {
        let (scheme, rest) = match input.split_once(':') {
            Some((scheme, rest))
                if scheme.eq_ignore_ascii_case("ipns") || scheme.eq_ignore_ascii_case("ipfs") =>
            {
                (scheme, rest.strip_prefix("//").ok_or(())?)
            }
            Some((prefix, _)) if !prefix.contains(['/', '?', '#']) => return Ok(None),
            _ => ("", input),
        };
        let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
        let (name, suffix) = rest.split_at(end);
        let ipns = scheme.eq_ignore_ascii_case("ipns");
        let (gateway, prefix) = if ipns || scheme.eq_ignore_ascii_case("ipfs") {
            let label = label(name, ipns).ok_or(())?;
            let prefix = format!("{label}.{}", scheme.to_ascii_lowercase());
            (self.ipfs.as_ref().ok_or(())?, prefix)
        } else if scheme.is_empty() && name.to_ascii_lowercase().ends_with(".eth") {
            if !dns_name(name) {
                return Err(());
            }
            let prefix = name[..name.len() - 4].to_ascii_lowercase();
            let gateway = self.ens.as_ref().ok_or(())?;
            // A shared gateway must not alias an ENS subdomain to an IPFS tenant.
            if self
                .ipfs
                .as_ref()
                .is_some_and(|ipfs| ipfs.authority == gateway.authority)
                && (prefix.ends_with(".ipfs") || prefix.ends_with(".ipns"))
            {
                return Err(());
            }
            (gateway, prefix)
        } else {
            return Ok(None);
        };
        let target = gateway.url(&prefix, suffix).ok_or(())?;
        let origin = wurl::Url::parse(&target)?.origin();
        Ok(Some(GatewayAddress {
            address: input[..input.len() - suffix.len()].to_owned(),
            origin,
            provider: gateway.authority.clone(),
            target,
        }))
    }
}

pub(super) fn resolve(input: &str) -> Result<Option<GatewayAddress>, ()> {
    configured().resolve(input)
}

/// A desktop address and the exact HTTP origin allowed to represent it.
/// Keep the original spelling (including case-sensitive CIDv0) for history.
#[derive(Clone, Debug)]
pub struct GatewayAddress {
    address: String,
    origin: String,
    pub provider: String,
    pub target: String,
}

impl GatewayAddress {
    pub fn from_input(input: &str) -> Option<Self> {
        if super::native_ipfs::selected(input.trim()) {
            return None;
        }
        resolve(input.trim()).ok()?
    }

    /// A redirect or link that changes even the port loses the alias.
    pub fn display(&self, destination: &str) -> Option<String> {
        let url = wurl::Url::parse(destination).ok()?;
        if url.origin() != self.origin || !url.username().is_empty() || !url.password().is_empty() {
            return None;
        }
        let href = url.href();
        let suffix = href.strip_prefix(&self.origin)?;
        Some(format!("{}{suffix}", self.address))
    }
}

// Wildcard localhost resolution is platform-dependent. Never send a local
// gateway's tenant names to the system DNS resolver.
pub(super) fn socket_addresses(netloc: &str) -> std::io::Result<Vec<std::net::SocketAddr>> {
    use std::net::ToSocketAddrs;
    if let Some((host, port)) = netloc.rsplit_once(':') {
        if host.ends_with(".localhost") && tenant(host) {
            let port = port.parse().map_err(|_| std::io::ErrorKind::InvalidInput)?;
            return Ok(vec![
                ([127, 0, 0, 1], port).into(),
                (std::net::Ipv6Addr::LOCALHOST, port).into(),
            ]);
        }
    }
    netloc.to_socket_addrs().map(Iterator::collect)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn gateways() -> Gateways {
        Gateways {
            ipfs: Gateway::parse("https://gw.example/"),
            ens: Gateway::parse("https://eth.example"),
        }
    }

    #[test]
    fn subdomain_addresses() {
        let resolve = |s: &str| gateways().resolve(s).unwrap().unwrap().target;
        let cid = "bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
        assert_eq!(
            resolve(&format!("IPFS://{cid}/a%20b?q=1#part")),
            format!("https://{cid}.ipfs.gw.example/a%20b?q=1#part")
        );
        assert!(
            resolve("ipfs://QmdfTbBqBPQ7VNxZEYEj14VmRuZBkqFbiwReogJgS1zR1n")
                .starts_with("https://bafy")
        );
        let key = "k2k4r8jl0yz8qjgqbmc2cdu5hkqek5rj6flgnlkyywynci20j0iuyfuj";
        assert_eq!(
            resolve(&format!("ipns://{key}")),
            format!("https://{key}.ipns.gw.example/")
        );
        assert_eq!(
            resolve("ipns://My-Site.example?lang=en"),
            "https://my--site-example.ipns.gw.example/?lang=en"
        );
        assert_eq!(
            resolve("Blog.Alice.ETH/a?next=https://example.org"),
            "https://blog.alice.eth.example/a?next=https://example.org"
        );
        for input in [
            "https://alice.eth",
            "example.eth.com",
            "file:///alice.eth",
            "about:blank",
            "mailto:alice.eth",
        ] {
            assert!(matches!(gateways().resolve(input), Ok(None)));
        }
    }

    #[test]
    fn display_only_preserves_the_exact_origin() {
        let address = gateways().resolve("Alice.eth/a").unwrap().unwrap();
        assert_eq!(
            address
                .display("https://alice.eth.example/b?q#f")
                .as_deref(),
            Some("Alice.eth/b?q#f")
        );
        for destination in [
            "http://alice.eth.example/",
            "https://alice.eth.example:444/",
            "https://alice.eth.example.evil.test/",
            "https://bob.eth.example/",
            "https://user@alice.eth.example/",
        ] {
            assert!(address.display(destination).is_none(), "{destination}");
        }
    }

    #[test]
    fn invalid_addresses_and_unconfigured_gateways_fail_closed() {
        for gateway in [
            "http://gw.example",
            "https://127.0.0.1",
            "https://user@gw.example",
            "https://gw.example/path",
            "https://gw.example:0",
            "https://gw.example?query",
        ] {
            assert!(Gateway::parse(gateway).is_none(), "{gateway}");
        }
        for input in [
            "ipfs://bad",
            "ipfs:bad",
            "ipns://user@host.test",
            "ipns://host.test:80",
            "ipns://a..b",
            "a..eth",
            "ipfs:///x",
            "ipns://bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi",
        ] {
            assert!(gateways().resolve(input).is_err(), "{input}");
        }
        let disabled = Gateways {
            ipfs: None,
            ens: None,
        };
        for input in ["alice.eth", "ipns://example.org"] {
            assert!(disabled.resolve(input).is_err());
        }
    }
}
