//! One-hop Kademlia provider lookup. Only the configured peer receives DHT queries.
use crate::{bitswap, Error, Result};
use cid::Cid;
use libp2p::{multiaddr::Protocol, Multiaddr, PeerId, StreamProtocol};
use prost::Message;
use std::time::Duration;

const GET_PROVIDERS: i32 = 3;
const KAD: StreamProtocol = StreamProtocol::new("/ipfs/kad/1.0.0");

#[derive(Message)]
struct Providers {
    #[prost(int32, tag = "1")]
    kind: i32,
    #[prost(bytes, tag = "2")]
    key: Vec<u8>,
    #[prost(message, repeated, tag = "9")]
    peers: Vec<Peer>,
}

#[derive(Message)]
struct Peer {
    #[prost(bytes, tag = "1")]
    id: Vec<u8>,
    #[prost(bytes, repeated, tag = "2")]
    addresses: Vec<Vec<u8>>,
}

// Referrals must not grant access to local services. Accept only literal
// unicast addresses, with no DNS, tunneling, relays or privileged ports.
fn address(bytes: Vec<u8>, id: PeerId) -> Option<String> {
    let addr = Multiaddr::try_from(bytes).ok()?;
    let mut parts = addr.iter();
    let public = match parts.next()? {
        Protocol::Ip4(ip) => !matches!(
            ip.octets(),
            [0 | 10 | 127 | 224..=255, ..]
                | [100, 64..=127, ..]
                | [169, 254, ..]
                | [172, 16..=31, ..]
                | [192, 0, 0 | 2, _]
                | [192, 88, 99, _]
                | [192, 168, ..]
                | [198, 18 | 19, ..]
                | [198, 51, 100, _]
                | [203, 0, 113, _]
        ),
        Protocol::Ip6(ip) => {
            matches!(ip.segments(), [0x2000..=0x3fff, ..])
                && !matches!(
                    ip.segments(),
                    [0x2001, 0..=0x1ff | 0xdb8, ..] | [0x2002, ..] | [0x3fff, 0..=0xfff, ..]
                )
        }
        _ => false,
    };
    if !public || !matches!(parts.next(), Some(Protocol::Tcp(1024..))) {
        return None;
    }
    match parts.next() {
        None => Some(format!("{addr}/p2p/{id}")),
        Some(Protocol::P2p(peer)) if peer == id && parts.next().is_none() => Some(addr.to_string()),
        _ => None,
    }
}

async fn providers(seed: &str, cid: &Cid) -> Result<Vec<String>> {
    let key = cid.hash().to_bytes();
    let reply: Providers = bitswap::exchange(
        seed,
        KAD,
        Providers {
            kind: GET_PROVIDERS,
            key: key.clone(),
            peers: vec![],
        },
    )
    .await?;
    if reply.kind != GET_PROVIDERS || reply.key != key {
        return Err(Error::Integrity);
    }
    let mut found = Vec::new();
    for peer in reply.peers {
        let Ok(id) = PeerId::from_bytes(&peer.id) else {
            continue;
        };
        if let Some(addr) = peer.addresses.into_iter().find_map(|a| address(a, id)) {
            if !found.contains(&addr) {
                found.push(addr);
            }
            if found.len() == 4 {
                break;
            }
        }
    }
    Ok(found)
}

async fn attempt(peer: &str, cid: &Cid) -> Result<Vec<u8>> {
    tokio::time::timeout(Duration::from_secs(3), bitswap::fetch(peer, cid))
        .await
        .map_err(|_| Error::Timeout)?
}

pub(super) async fn fetch(
    seed: &str,
    preferred: &mut Option<String>,
    cid: &Cid,
) -> Result<Vec<u8>> {
    if let Some(peer) = preferred.take() {
        if let Ok(data) = attempt(&peer, cid).await {
            *preferred = Some(peer);
            return Ok(data);
        }
    }
    if let Ok(data) = attempt(seed, cid).await {
        return Ok(data);
    }
    for peer in providers(seed, cid).await? {
        if let Ok(data) = attempt(&peer, cid).await {
            *preferred = Some(peer);
            return Ok(data);
        }
    }
    Err(Error::Missing)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn router_receives_multihash_and_only_public_tcp_providers_survive() {
        let cid = bitswap::tests::cid(b"site");
        let id = PeerId::random();
        let public = "/ip4/8.8.8.8/tcp/4001";
        let seed = bitswap::tests::serve(KAD, move |request: Providers| {
            assert_eq!(request.kind, GET_PROVIDERS);
            assert_eq!(request.key, cid.hash().to_bytes());
            let peers = [
                "/ip4/127.0.0.1/tcp/4001",
                "/ip4/192.168.1.2/tcp/4001",
                "/ip4/169.254.169.254/tcp/8080",
                "/ip6/::ffff:127.0.0.1/tcp/4001",
                "/ip6/fd00::1/tcp/4001",
                "/dns/localhost/tcp/4001",
                "/ip4/8.8.8.8/tcp/80",
                "/ip4/8.8.8.8/tcp/4001/p2p-circuit",
                public,
                public,
            ]
            .into_iter()
            .map(|a| Peer {
                id: id.to_bytes(),
                addresses: vec![a.parse::<Multiaddr>().unwrap().to_vec()],
            })
            .collect();
            Providers { peers, ..request }
        });
        let rt = tokio::runtime::Builder::new_current_thread()
            .enable_all()
            .build()
            .unwrap();
        assert_eq!(
            rt.block_on(providers(&seed, &cid)).unwrap(),
            [format!("{public}/p2p/{id}")]
        );
    }
}
