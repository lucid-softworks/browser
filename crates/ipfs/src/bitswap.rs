//! Read-only Bitswap 1.2. One authenticated connection per request.
//! Wire format: https://specs.ipfs.tech/bitswap-protocol/
use crate::{Error, Result, MAX_BLOCK};
use cid::Cid;
use libp2p::{
    futures::{AsyncReadExt, AsyncWriteExt, StreamExt},
    multiaddr::Protocol,
    noise,
    swarm::{Stream, SwarmEvent},
    tcp, yamux, Multiaddr, StreamProtocol, Swarm, SwarmBuilder,
};
use prost::Message;
use unsigned_varint::{aio, encode};

const PROTOCOL: StreamProtocol = StreamProtocol::new("/ipfs/bitswap/1.2.0");
const MAX_MESSAGE: usize = 4 * 1024 * 1024;

#[derive(Message)]
struct Request {
    #[prost(message, required, tag = "1")]
    wantlist: Wantlist,
}
#[derive(Message)]
struct Wantlist {
    #[prost(message, required, tag = "1")]
    entry: Entry,
}
#[derive(Message)]
struct Entry {
    #[prost(bytes, tag = "1")]
    block: Vec<u8>,
    #[prost(int32, tag = "2")]
    priority: i32,
    #[prost(bool, tag = "5")]
    send_dont_have: bool,
}

// Only one outstanding request. Never allocate a list of unsolicited blocks.
#[derive(Message)]
struct Response {
    #[prost(message, optional, tag = "3")]
    payload: Option<Payload>,
}
#[derive(Message)]
struct Payload {
    #[prost(bytes, tag = "1")]
    prefix: Vec<u8>,
    #[prost(bytes, tag = "2")]
    data: Vec<u8>,
}

fn swarm() -> Result<Swarm<libp2p_stream::Behaviour>> {
    Ok(SwarmBuilder::with_new_identity()
        .with_tokio()
        .with_tcp(
            tcp::Config::default(),
            noise::Config::new,
            yamux::Config::default,
        )
        .map_err(|_| Error::Peer)?
        .with_behaviour(|_| libp2p_stream::Behaviour::new())
        .map_err(|_| Error::Peer)?
        .build())
}

async fn send(stream: &mut Stream, message: impl Message) -> Result<()> {
    let bytes = message.encode_to_vec();
    let mut len = encode::usize_buffer();
    stream
        .write_all(encode::usize(bytes.len(), &mut len))
        .await
        .map_err(|_| Error::Peer)?;
    stream.write_all(&bytes).await.map_err(|_| Error::Peer)?;
    stream.flush().await.map_err(|_| Error::Peer)
}

async fn receive<M: Message + Default>(stream: &mut Stream, limit: usize) -> Result<M> {
    let len = aio::read_usize(&mut *stream)
        .await
        .map_err(|_| Error::Peer)?;
    if len > limit {
        return Err(Error::Limit);
    }
    let mut buf = vec![0; len];
    stream.read_exact(&mut buf).await.map_err(|_| Error::Peer)?;
    M::decode(buf.as_slice()).map_err(|_| Error::Peer)
}

pub(super) async fn exchange<M: Message + Default>(
    address: &str,
    protocol: StreamProtocol,
    request: impl Message,
) -> Result<M> {
    let addr: Multiaddr = address.parse().map_err(|_| Error::Peer)?;
    let mut parts = addr.iter();
    let (
        Some(Protocol::Ip4(_) | Protocol::Ip6(_)),
        Some(Protocol::Tcp(_)),
        Some(Protocol::P2p(peer)),
        None,
    ) = (parts.next(), parts.next(), parts.next(), parts.next())
    else {
        return Err(Error::Peer);
    };
    let mut swarm = swarm()?;
    let mut control = swarm.behaviour().new_control();
    let mut incoming = if protocol == PROTOCOL {
        Some(control.accept(PROTOCOL).map_err(|_| Error::Peer)?)
    } else {
        None
    };
    swarm.dial(addr).map_err(|_| Error::Peer)?;
    loop {
        match swarm.select_next_some().await {
            SwarmEvent::ConnectionEstablished { peer_id, .. } if peer_id == peer => break,
            SwarmEvent::OutgoingConnectionError { .. } => return Err(Error::Peer),
            _ => {}
        }
    }
    // Bitswap peers send replies on their own stream. Poll the swarm while
    // negotiating both streams, and close it on completion or cancellation.
    let exchange = async move {
        let mut outgoing = control
            .open_stream(peer, protocol)
            .await
            .map_err(|_| Error::Peer)?;
        send(&mut outgoing, request).await?;
        if let Some(incoming) = incoming.as_mut() {
            let (sender, mut stream) = incoming.next().await.ok_or(Error::Peer)?;
            if sender != peer {
                return Err(Error::Peer);
            }
            receive(&mut stream, MAX_MESSAGE).await
        } else {
            receive(&mut outgoing, 64 * 1024).await
        }
    };
    let drive = async move {
        while let Some(event) = swarm.next().await {
            if matches!(event, SwarmEvent::ConnectionClosed { .. }) {
                break;
            }
        }
        Err(Error::Peer)
    };
    libp2p::futures::future::select(Box::pin(exchange), Box::pin(drive))
        .await
        .factor_first()
        .0
}

pub(super) async fn fetch(address: &str, cid: &Cid) -> Result<Vec<u8>> {
    let response: Response = exchange(
        address,
        PROTOCOL,
        Request {
            wantlist: Wantlist {
                entry: Entry {
                    block: cid.to_bytes(),
                    priority: 1,
                    send_dont_have: true,
                },
            },
        },
    )
    .await?;
    let block = response.payload.ok_or(Error::Missing)?;
    if block.data.len() > MAX_BLOCK {
        return Err(Error::Limit);
    }
    let expected = [cid.version() as u8, cid.codec() as u8, 0x12, 32];
    if block.prefix != expected || !crate::verified(cid, &block.data) {
        return Err(Error::Integrity);
    }
    Ok(block.data)
}
#[cfg(test)]
pub(crate) mod tests {
    use super::*;
    use crate::{get, slot, Error};
    use sha2::{Digest, Sha256};
    use std::{
        sync::mpsc,
        time::{Duration, Instant},
    };

    pub(crate) fn cid(data: &[u8]) -> Cid {
        Cid::new_v1(
            crate::RAW,
            cid::multihash::Multihash::wrap(0x12, &Sha256::digest(data)).unwrap(),
        )
    }

    // A real Noise/Yamux loopback peer. It opens a separate response stream,
    // including when deliberately lying about the requested bytes.
    fn peer(expected: Cid, data: &'static [u8]) -> String {
        serve(PROTOCOL, move |req: Request| {
            assert_eq!(req.wantlist.entry.block, expected.to_bytes());
            Response {
                payload: Some(Payload {
                    prefix: vec![1, 0x55, 0x12, 32],
                    data: data.to_vec(),
                }),
            }
        })
    }

    pub(crate) fn serve<Req, Res>(
        protocol: StreamProtocol,
        handler: impl FnOnce(Req) -> Res + Send + 'static,
    ) -> String
    where
        Req: Message + Default + 'static,
        Res: Message + 'static,
    {
        let (tx, rx) = mpsc::channel();
        std::thread::spawn(move || {
            let rt = tokio::runtime::Builder::new_current_thread()
                .enable_all()
                .build()
                .unwrap();
            rt.block_on(async move {
                let mut node = swarm().unwrap();
                let mut control = node.behaviour().new_control();
                let mut incoming = control.accept(protocol.clone()).unwrap();
                node.listen_on("/ip4/127.0.0.1/tcp/0".parse().unwrap())
                    .unwrap();
                let mut tx = Some(tx);
                tokio::spawn(async move {
                    let (remote, mut stream) = incoming.next().await.unwrap();
                    let req = receive(&mut stream, MAX_MESSAGE).await.unwrap();
                    let mut reply = if protocol == PROTOCOL {
                        control.open_stream(remote, PROTOCOL).await.unwrap()
                    } else {
                        stream
                    };
                    send(&mut reply, handler(req)).await.unwrap();
                    let _ = reply.close().await;
                });
                let _ = tokio::time::timeout(Duration::from_secs(6), async {
                    loop {
                        match node.select_next_some().await {
                            SwarmEvent::NewListenAddr { address, .. } => {
                                if let Some(tx) = tx.take() {
                                    tx.send(format!("{address}/p2p/{}", node.local_peer_id()))
                                        .unwrap();
                                }
                            }
                            SwarmEvent::ConnectionClosed { .. } => break,
                            _ => {}
                        }
                    }
                })
                .await;
            });
        });
        rx.recv_timeout(Duration::from_secs(5)).unwrap()
    }

    #[test]
    fn local_peer_and_offline_integrity() {
        let data = b"<!doctype html><title>Offline</title>";
        let root = cid(data);
        let dir = tempfile::tempdir().unwrap();
        let read = |peer: &str| {
            get(
                false,
                peer,
                Some(dir.path()),
                root,
                "/",
                Some(Instant::now() + Duration::from_secs(5)),
            )
            .map(|file| file.bytes)
        };
        assert_eq!(read(&peer(root, b"wrong")), Err(Error::Integrity));
        assert_eq!(read("offline"), Err(Error::Missing));
        let address = peer(root, data);
        assert_eq!(read(&address).unwrap(), data);
        assert_eq!(read("offline").unwrap(), data);
        std::fs::write(slot(dir.path(), &root), b"corrupt").unwrap();
        assert_eq!(read("offline"), Err(Error::Missing));
        assert!(read(&address).is_err());
    }
}
