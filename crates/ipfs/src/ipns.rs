//! One-hop signed IPNS resolution. Ask only the configured Kademlia peer.
//! Never follow referrals or treat an unsigned DNSLink answer as verified.
use super::{bitswap, store, Error, Result};
use cid::Cid;
use libp2p::{PeerId, StreamProtocol};
use prost::Message;
use rust_ipns::Record;
use std::{
    collections::HashMap,
    io::Read,
    path::Path,
    sync::{Mutex, OnceLock},
};

const GET_VALUE: i32 = 1;
const MAX_NAMES: usize = 256;

#[derive(Message)]
struct GetValue {
    #[prost(int32, tag = "1")]
    kind: i32,
    #[prost(bytes, tag = "2")]
    key: Vec<u8>,
    #[prost(message, optional, tag = "3")]
    record: Option<DhtRecord>,
}
#[derive(Message)]
struct DhtRecord {
    #[prost(bytes, tag = "1")]
    key: Vec<u8>,
    #[prost(bytes, tag = "2")]
    value: Vec<u8>,
}

async fn lookup(peer: &str, name: PeerId) -> Result<Vec<u8>> {
    let mut key = b"/ipns/".to_vec();
    key.extend(name.to_bytes());
    let reply: GetValue = bitswap::exchange(
        peer,
        StreamProtocol::new("/ipfs/kad/1.0.0"),
        GetValue {
            kind: GET_VALUE,
            key: key.clone(),
            record: None,
        },
    )
    .await?;
    let record = reply.record.ok_or(Error::Missing)?;
    if reply.kind != GET_VALUE || record.key != key {
        return Err(Error::Integrity);
    }
    Ok(record.value)
}

fn validate(name: PeerId, bytes: &[u8]) -> Result<(Record, Cid)> {
    let record = Record::decode(bytes).map_err(|_| Error::Integrity)?;
    record.verify(name).map_err(|_| Error::Integrity)?;
    let root = std::str::from_utf8(record.value())
        .map_err(|_| Error::Unsupported)?
        .strip_prefix("/ipfs/")
        .filter(|s| !s.contains('/'))
        .ok_or(Error::Unsupported)?;
    let cid = root.parse::<Cid>().map_err(|_| Error::Unsupported)?;
    if cid.to_string() != root {
        return Err(Error::Unsupported);
    }
    Ok((record, cid.into_v1().map_err(|_| Error::Unsupported)?))
}

fn check_order(new: &Record, previous: &Record) -> Result<()> {
    if new.compare(previous).map_err(|_| Error::Integrity)?.is_lt()
        || (new.sequence() == previous.sequence() && new.value() != previous.value())
    {
        return Err(Error::Integrity);
    }
    Ok(())
}

pub(super) async fn resolve(peer: &str, cache: Option<&Path>, id: &Cid) -> Result<Cid> {
    let name = PeerId::from_bytes(&id.hash().to_bytes()).map_err(|_| Error::Unsupported)?;
    let incoming = if peer == "offline" {
        None
    } else {
        Some(lookup(peer, name).await?)
    };
    // Serialize the compare-and-store step, including simultaneous tab loads.
    static NAMES: OnceLock<Mutex<HashMap<PeerId, Record>>> = OnceLock::new();
    let mut names = NAMES
        .get_or_init(Default::default)
        .lock()
        .map_err(|_| Error::Integrity)?;
    let path = cache.map(|dir| dir.join("ipns-v1").join(name.to_base58()));
    let mut cached = Vec::new();
    if let Some(file) = path.as_ref().and_then(|p| std::fs::File::open(p).ok()) {
        file.take(10241)
            .read_to_end(&mut cached)
            .map_err(|_| Error::Integrity)?;
    }
    let (record, root) = validate(name, incoming.as_deref().unwrap_or(&cached))?;
    if let Some(previous) = names.get(&name) {
        check_order(&record, previous)?;
    } else if names.len() >= MAX_NAMES {
        return Err(Error::Limit);
    }
    // Even an expired but authentic record provides a sequence floor.
    if let Ok(old) = Record::decode(&cached) {
        if old.verify_signature(name).is_ok() {
            check_order(&record, &old)?;
        }
    }
    if let (Some(bytes), Some(path)) = (incoming, path) {
        let count = std::fs::read_dir(path.parent().unwrap())
            .map_or(0, |files| files.take(MAX_NAMES).count());
        if path.exists() || count < MAX_NAMES {
            let _ = store(&path, &bytes);
        }
    }
    names.insert(name, record);
    Ok(root)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{Duration, SystemTime};

    #[test]
    fn named_content_uses_a_signed_record_and_pins_the_snapshot() {
        use crate::{get, slot};
        use sha2::{Digest, Sha256};
        let dir = tempfile::tempdir().unwrap();
        let data = b"verified";
        let root = Cid::new_v1(
            crate::RAW,
            cid::multihash::Multihash::wrap(0x12, &Sha256::digest(data)).unwrap(),
        );
        store(&slot(dir.path(), &root), data).unwrap();
        let key = libp2p::identity::Keypair::generate_ed25519();
        let name = key.public().to_peer_id();
        let id = Cid::new_v1(
            0x72,
            cid::multihash::Multihash::from_bytes(&name.to_bytes()).unwrap(),
        );
        let read = |address: &str| {
            get(false, address, Some(dir.path()), id, "/", None).map(|f| (f.root, f.bytes))
        };
        let peer = |seq| {
            let value = Record::new(
                &key,
                format!("/ipfs/{root}"),
                (SystemTime::now() + Duration::from_secs(120)).into(),
                seq,
                Duration::from_secs(10),
            )
            .unwrap()
            .encode()
            .unwrap();
            bitswap::tests::serve(
                StreamProtocol::new("/ipfs/kad/1.0.0"),
                move |mut req: GetValue| {
                    assert_eq!(req.kind, GET_VALUE);
                    assert_eq!(req.key, [b"/ipns/".as_slice(), &name.to_bytes()].concat());
                    req.record = Some(DhtRecord {
                        key: req.key.clone(),
                        value,
                    });
                    req
                },
            )
        };
        assert_eq!(read(&peer(2)).unwrap(), (root, data.to_vec()));
        assert_eq!(read(&peer(1)), Err(Error::Integrity));
        assert_eq!(read("offline").unwrap(), (root, data.to_vec()));
    }

    #[test]
    fn signed_names_reject_expiry_wrong_publisher_and_rollback() {
        let key = libp2p::identity::Keypair::generate_ed25519();
        let name = key.public().to_peer_id();
        let value = "/ipfs/bafybeigdyrzt5sfp7udm7hu76uh7y26nf3efuylqabf3oclgtqy55fbzdi";
        let make = |time: SystemTime, seq| {
            Record::new(&key, value, time.into(), seq, Duration::from_secs(10))
                .unwrap()
                .encode()
                .unwrap()
        };
        let later = SystemTime::now() + Duration::from_secs(120);
        let bytes = make(later, 2);
        let (current, root) = validate(name, &bytes).unwrap();
        assert_eq!(format!("/ipfs/{root}"), value);
        let old = validate(name, &make(later, 1)).unwrap().0;
        assert_eq!(check_order(&old, &current), Err(Error::Integrity));
        assert!(validate(PeerId::random(), &bytes).is_err());
        assert!(validate(name, &make(SystemTime::UNIX_EPOCH, 3)).is_err());
        let mut tampered = bytes;
        *tampered.last_mut().unwrap() ^= 1;
        assert!(validate(name, &tampered).is_err());
    }
}
