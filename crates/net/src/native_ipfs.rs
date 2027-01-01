//! Native IPFS is explicitly selected per process, never a gateway retry.
use super::{cache_dir, content_type_from_url, gateway, RequestFailure, RequestKind, ResponseMeta};
use std::sync::OnceLock;

fn peer() -> Option<&'static str> {
    static PEER: OnceLock<Option<String>> = OnceLock::new();
    PEER.get_or_init(|| {
        std::env::var("BROWSER_IPFS_PEER")
            .ok()
            .filter(|s| !s.is_empty())
    })
    .as_deref()
}

pub(super) fn selected(input: &str) -> bool {
    input
        .get(..5)
        .is_some_and(|s| s.eq_ignore_ascii_case("ipfs:") || s.eq_ignore_ascii_case("ipns:"))
        && peer().is_some()
}

fn failure() -> RequestFailure {
    RequestFailure {
        status: 0,
        category: "ipfs",
        message: "Could not retrieve verified IPFS content".into(),
    }
}

// Canonical CIDv1 gives every spelling of the same content a single origin.
pub(super) fn target(input: &str) -> Result<String, RequestFailure> {
    let url = wurl::Url::parse(input).map_err(|_| failure())?;
    if !matches!(url.scheme(), "ipfs" | "ipns")
        || !url.username().is_empty()
        || !url.password().is_empty()
        || !url.port_str().is_empty()
    {
        return Err(failure());
    }
    let mutable = url.scheme() == "ipns";
    let root = gateway::label(&url.hostname(), mutable).ok_or_else(failure)?;
    let id = root.parse::<cid::Cid>().map_err(|_| failure())?;
    if mutable != (id.codec() == 0x72) || (mutable && url.hostname().contains('.')) {
        return Err(failure());
    }
    let path = url.path_str();
    let path = if path.is_empty() { "/" } else { &path };
    Ok(format!(
        "{}://{root}{path}{}{}",
        url.scheme(),
        url.query_str(),
        url.fragment_str()
    ))
}

pub(super) fn fetch(
    method: &str,
    input: &str,
    kind: RequestKind,
    on_chunk: &mut dyn FnMut(&[u8]),
) -> Result<ResponseMeta, RequestFailure> {
    if method != "GET" {
        return Err(failure());
    }
    let deadline = match kind {
        RequestKind::Navigation(d) => d,
        RequestKind::Resource | RequestKind::Image { .. } | RequestKind::PageResource => None,
        RequestKind::Bounded(_) | RequestKind::Media(_) => return Err(failure()),
    };
    let target = target(input)?;
    let url = wurl::Url::parse(&target).map_err(|_| failure())?;
    let root = url.hostname().parse().map_err(|_| failure())?;
    let path = url.path_str();
    let file = browser_ipfs::get(
        std::env::var("BROWSER_IPFS_DISCOVERY").as_deref() == Ok("1"),
        peer().ok_or_else(failure)?,
        cache_dir().as_deref(),
        root,
        &path,
        deadline,
    )
    .map_err(|_| failure())?;
    // Pin the resolved snapshot. Every relative resource is addressed under
    // the same immutable CID, even if the publisher subsequently updates IPNS.
    let mut final_url = format!(
        "ipfs://{}{path}{}{}",
        file.root,
        url.query_str(),
        url.fragment_str()
    );
    let content_type = if file.directory_index {
        if !path.ends_with('/') {
            let end = final_url.find(['?', '#']).unwrap_or(final_url.len());
            final_url.insert(end, '/');
        }
        "text/html; charset=utf-8".to_owned()
    } else {
        content_type_from_url(&path)
    };
    on_chunk(&file.bytes);
    Ok(ResponseMeta {
        status: 200,
        status_text: "OK".into(),
        content_type,
        final_url,
        headers: Vec::new(),
        cross_origin_isolated: false,
        verified_ipfs: true,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn canonical_origins_and_signed_names() {
        let v0 = "QmdfTbBqBPQ7VNxZEYEj14VmRuZBkqFbiwReogJgS1zR1n";
        let v1 = v0.parse::<cid::Cid>().unwrap().into_v1().unwrap();
        let canonical = target(&format!("IPFS://{v0}/docs?q=1#part")).unwrap();
        assert_eq!(canonical, format!("ipfs://{v1}/docs?q=1#part"));
        let key = "k2k4r8jl0yz8qjgqbmc2cdu5hkqek5rj6flgnlkyywynci20j0iuyfuj";
        assert_eq!(
            target(&format!("ipns://{key}")).unwrap(),
            format!("ipns://{key}/")
        );
        assert!(target(&format!("ipfs://{key}/")).is_err());
        assert!(target("ipns://example.org").is_err());
        assert!(target(&format!("ipfs://user@{v0}/")).is_err());
        assert!(target(&format!("ipfs://{v0}:8443/")).is_err());
    }
}
