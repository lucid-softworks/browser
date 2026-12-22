//! Data channels for extension documents. Local peers share an address registry.
//! External peers require STUN configuration and granted candidate addresses.
mod stun;
mod turn;
mod video;
use super::*;
use base64::{engine::general_purpose::STANDARD, Engine as _};
use std::{
    net::{SocketAddr, UdpSocket},
    sync::mpsc,
};
use str0m::{
    change::{SdpAnswer, SdpOffer, SdpPendingOffer},
    channel::{ChannelConfig, ChannelId, Reliability},
    media::{Direction, MediaKind, MediaTime, Mid},
    net::{Protocol, Receive},
    Candidate, Event, Input, Output, Rtc, RtcConfig,
};

pub(super) type Addresses = Arc<Mutex<BTreeSet<SocketAddr>>>;
type Remote = Arc<Mutex<BTreeSet<SocketAddr>>>;
pub(super) struct Endpoint {
    tx: mpsc::SyncSender<Value>,
    remote: Option<Remote>,
}
pub(super) type Peers = HashMap<u64, Endpoint>;

pub(super) fn call(
    client: &mut Client,
    broker: &Arc<Broker>,
    args: Value,
) -> Result<Value, String> {
    let addresses = &broker.peer_addresses;
    let key = args["peer"].as_u64().ok_or("Missing peer ID")?;
    match args["method"].as_str() {
        Some("new") => {
            if client.peers.len() >= 4 || client.peers.contains_key(&key) {
                return Err("Peer limit reached".into());
            }
            let urls = args["servers"]
                .as_array()
                .map(Vec::as_slice)
                .unwrap_or_default();
            if urls.len() > 4 {
                return Err("At most four ICE servers".into());
            }
            let servers = urls
                .iter()
                .map(|url| stun::Server::parse(broker, url))
                .collect::<Result<Vec<_>, String>>()?;
            let relay_only = args["relay"] == true;
            if relay_only && !servers.iter().any(|s| s.credentials.is_some()) {
                return Err("Relay policy requires a TURN server".into());
            }
            let remote = (!servers.is_empty()).then(Remote::default);
            let ipv6 = servers.first().is_some_and(stun::Server::ipv6);
            if servers.iter().any(|s| s.ipv6() != ipv6) {
                return Err("Mixed ICE address families are unsupported".into());
            }
            let socket = UdpSocket::bind(if ipv6 {
                "[::]:0"
            } else if remote.is_some() {
                "0.0.0.0:0"
            } else {
                "127.0.0.1:0"
            })
            .map_err(|e| e.to_string())?;
            let port = socket.local_addr().map_err(|e| e.to_string())?.port();
            let addr = if ipv6 {
                SocketAddr::from((std::net::Ipv6Addr::LOCALHOST, port))
            } else {
                SocketAddr::from(([127, 0, 0, 1], port))
            };
            let (tx, rx) = mpsc::sync_channel(32);
            let queue = client.queue.clone();
            let addresses = addresses.clone();
            let peer = Transport {
                relay_only,
                servers,
                broker: Arc::downgrade(broker),
                remote: remote.clone(),
                socket,
                addr,
                addresses,
                queue,
                key,
            };
            {
                let mut active = peer.addresses.lock().unwrap();
                if active.len() >= 16 {
                    return Err("Extension peer limit reached".into());
                }
                active.insert(addr);
            }
            std::thread::Builder::new()
                .stack_size(8 * 1024 * 1024)
                .name("extension-rtc".into())
                .spawn(move || {
                    if let Err(error) = peer.run(rx) {
                        let _ = peer.emit(json!({"kind":"failed","error":error.to_string()}));
                    }
                })
                .map_err(|e| e.to_string())?;
            client.peers.insert(key, Endpoint { tx, remote });
        }
        Some("close") => {
            client.peers.remove(&key);
        }
        _ => {
            let limit = if args["method"] == "video" {
                1_250_000
            } else {
                128 * 1024
            };
            if args.to_string().len() > limit {
                return Err("Peer command too large".into());
            }
            // Reject out-of-scope ICE addresses before starting connectivity checks.
            // The transmit loop rechecks ownership in case a peer closes meanwhile.
            let endpoint = client.peers.get(&key).ok_or("Peer closed")?;
            let mut additions = BTreeSet::new();
            let mut check = |line: &str| -> Result<(), String> {
                let candidate = Candidate::from_sdp_string(line).map_err(|e| e.to_string())?;
                if !addresses.lock().unwrap().contains(&candidate.addr()) {
                    if endpoint.remote.is_none() || !stun::allowed(broker, candidate.addr()) {
                        return Err(
                            "Candidate is not an active extension peer or granted destination"
                                .into(),
                        );
                    }
                    additions.insert(candidate.addr());
                }
                Ok(())
            };
            if let Some(line) = args["candidate"].as_str() {
                check(line)?;
            }
            if let Some(sdp) = args["sdp"].as_str() {
                for line in sdp.lines().filter_map(|line| line.strip_prefix("a=")) {
                    if line.starts_with("candidate:") {
                        check(line)?;
                    }
                }
            }
            if let Some(remote) = &endpoint.remote {
                let mut approved = remote.lock().unwrap();
                if approved.union(&additions).count() > 64 {
                    return Err("Too many remote candidates".into());
                }
                approved.extend(additions);
            }
            endpoint
                .tx
                .try_send(args)
                .map_err(|_| "Peer busy or closed")?;
        }
    }
    Ok(Value::Null)
}

struct Transport {
    relay_only: bool,
    servers: Vec<stun::Server>,
    broker: Weak<Broker>,
    remote: Option<Remote>,
    socket: UdpSocket,
    addr: SocketAddr,
    addresses: Addresses,
    queue: Weak<Queue>,
    key: u64,
}
impl Drop for Transport {
    fn drop(&mut self) {
        self.addresses.lock().unwrap().remove(&self.addr);
    }
}
type ResultOf<T> = Result<T, Box<dyn std::error::Error>>;
struct Peer {
    rtc: Rtc,
    channels: HashMap<u64, ChannelId>,
    pending: Option<SdpPendingOffer>,
    offered: Vec<Mid>,
    negotiated: Vec<Mid>,
    video: Option<Mid>,
    audio: Option<Mid>,
    encoder: Option<opus_pure::OpusEncoder>,
    samples: u64,
}
impl Peer {
    fn command(&mut self, a: &Value) -> ResultOf<Value> {
        let sdp = || a["sdp"].as_str().ok_or("Expected SDP");
        let id = || a["id"].as_u64().ok_or("Expected channel");
        match a["method"].as_str() {
            Some("offer") => {
                let direction = |key: &str| match a[key].as_str() {
                    Some("sendrecv") => Some(Direction::SendRecv),
                    Some("recvonly") => Some(Direction::RecvOnly),
                    Some("sendonly") => Some(Direction::SendOnly),
                    _ => None,
                };
                let video = direction("video");
                let audio = direction("audio");
                let configs = a["channels"]
                    .as_array()
                    .filter(|v| v.len() <= 16)
                    .ok_or("Invalid channel list")?;
                if configs.is_empty() && video.is_none() && audio.is_none() {
                    return Err("Expected channels or media".into());
                }
                let mut api = self.rtc.sdp_api();
                for (kind, dir, label) in [
                    (MediaKind::Video, video, "video"),
                    (MediaKind::Audio, audio, "audio"),
                ] {
                    if let Some(dir) = dir {
                        self.offered
                            .push(api.add_media(kind, dir, Some(label.into()), None, None));
                    }
                }
                for c in configs {
                    let reliability = if let Some(n) = c["maxRetransmits"].as_u64() {
                        Reliability::MaxRetransmits {
                            retransmits: u16::try_from(n)?,
                        }
                    } else if let Some(n) = c["maxPacketLifeTime"].as_u64() {
                        Reliability::MaxPacketLifetime {
                            lifetime: u16::try_from(n)?,
                        }
                    } else {
                        Reliability::Reliable
                    };
                    let config = ChannelConfig {
                        label: c["label"].as_str().ok_or("Missing label")?.into(),
                        ordered: c["ordered"] != false,
                        protocol: c["protocol"].as_str().unwrap_or_default().into(),
                        reliability,
                        negotiated: None,
                    };
                    let cid = api.add_channel_with_config(config);
                    self.channels
                        .insert(c["id"].as_u64().ok_or("Missing channel ID")?, cid);
                }
                let (offer, pending) = api.apply().ok_or("No new offer")?;
                self.pending = Some(pending);
                return Ok(json!({"type":"offer","sdp":offer.to_sdp_string()}));
            }
            Some("acceptOffer") => {
                let offer = SdpOffer::from_sdp_string(sdp()?)?;
                let answer = self.rtc.sdp_api().accept_offer(offer)?;
                return Ok(json!({"type":"answer","sdp":answer.to_sdp_string()}));
            }
            Some("acceptAnswer") => {
                let answer = SdpAnswer::from_sdp_string(sdp()?)?;
                self.rtc
                    .sdp_api()
                    .accept_answer(self.pending.take().ok_or("No offer")?, answer)?;
                // str0m emits MediaAdded only for remotely created media.
                self.negotiated.append(&mut self.offered);
            }
            Some("ice") => {
                let c = Candidate::from_sdp_string(
                    a["candidate"].as_str().ok_or("Missing candidate")?,
                )?;
                self.rtc.add_remote_candidate(c);
            }
            Some("video") => {
                let mid = self.video.ok_or("No outgoing video")?;
                let time = a["timestamp"].as_u64().ok_or("Missing frame timestamp")?;
                let (_, packet) = recording::av1(a)?;
                let writer = self.rtc.writer(mid).ok_or("Video not connected")?;
                let pt = writer.payload_params().next().ok_or("No AV1 codec")?.pt();
                writer.write(pt, Instant::now(), MediaTime::from_micros(time), packet)?;
            }
            Some("audio") => {
                let mid = self.audio.ok_or("No outgoing audio")?;
                let bytes = STANDARD.decode(a["pcm"].as_str().ok_or("Expected PCM")?)?;
                if bytes.is_empty() || bytes.len() > 19200 || !bytes.len().is_multiple_of(1920) {
                    return Err("Expected mono 20 ms audio frames".into());
                }
                if self.encoder.is_none() {
                    self.encoder = Some(
                        opus_pure::OpusEncoder::new(48000, 1, opus_pure::Application::Audio)
                            .map_err(|e| e.to_string())?,
                    );
                }
                let encoder = self.encoder.as_mut().unwrap();
                for chunk in bytes.as_chunks::<1920>().0 {
                    let samples = chunk
                        .as_chunks::<2>()
                        .0
                        .iter()
                        .map(|p| i16::from_le_bytes(*p))
                        .collect::<Vec<_>>();
                    let mut packet = [0u8; 1275];
                    let n = encoder
                        .encode_s16(&samples, 960, &mut packet)
                        .map_err(|e| e.to_string())?;
                    let writer = self.rtc.writer(mid).ok_or("Audio not connected")?;
                    let pt = writer.payload_params().next().ok_or("No Opus codec")?.pt();
                    writer.write(
                        pt,
                        Instant::now(),
                        MediaTime::from_millis(self.samples / 48),
                        packet[..n].to_vec(),
                    )?;
                    self.samples += 960;
                }
            }
            Some("send") => {
                let cid = *self.channels.get(&id()?).ok_or("Unknown channel")?;
                let mut channel = self.rtc.channel(cid).ok_or("Channel closed")?;
                let bytes = STANDARD.decode(a["data"].as_str().ok_or("Expected data")?)?;
                if bytes.len() > 65536 || !channel.write(a["binary"] == true, &bytes)? {
                    return Err("Channel buffer full".into());
                }
            }
            Some("closeChannel") => {
                if let Some(cid) = self.channels.remove(&id()?) {
                    self.rtc.direct_api().close_data_channel(cid);
                }
            }
            _ => return Err("Unknown peer command".into()),
        }
        Ok(Value::Null)
    }
    fn key(&self, id: ChannelId) -> Option<u64> {
        self.channels
            .iter()
            .find(|(_, c)| **c == id)
            .map(|(k, _)| *k)
    }
}
impl Transport {
    fn permits(&self, addr: SocketAddr) -> bool {
        self.addresses.lock().unwrap().contains(&addr)
            || self
                .remote
                .as_ref()
                .is_some_and(|r| r.lock().unwrap().contains(&addr))
                && self
                    .broker
                    .upgrade()
                    .is_some_and(|b| stun::allowed(&b, addr))
    }
    fn emit(&self, data: Value) -> ResultOf<()> {
        self.queue
            .upgrade()
            .ok_or("Document closed")?
            .push(json!({"type":"rtc","peer":self.key,"data":data}))?;
        Ok(())
    }
    fn run(&self, rx: mpsc::Receiver<Value>) -> ResultOf<()> {
        let mut rtc = RtcConfig::new()
            .clear_codecs()
            .enable_opus(true, false)
            .enable_av1(true)
            .set_crypto_provider(Arc::new(str0m::crypto::from_feature_flags()))
            .build(Instant::now());
        let mut local = self.addr;
        let mut relay = None;
        for server in &self.servers {
            if let Some((user, password)) = &server.credentials {
                let allocation =
                    server
                        .resolve(&self.socket, &self.broker)
                        .and_then(|(base, addr)| {
                            turn::Relay::allocate(&self.socket, base, addr, user, password)
                                .map(|r| (base, r))
                        });
                match allocation {
                    Ok((base, r)) => {
                        local = r.address;
                        rtc.add_local_candidate(Candidate::relayed(local, base, "udp")?)
                            .ok_or("Invalid TURN candidate")?;
                        relay = Some((server, r));
                        break;
                    }
                    Err(error) => self.emit(
                        json!({"kind":"iceerror","url":server.url,"reason":error.to_string()}),
                    )?,
                }
                continue;
            }
            if self.relay_only {
                continue;
            }
            match server.gather(&self.socket, &self.broker) {
                Ok((base, mapped)) => {
                    local = base;
                    if base != mapped {
                        rtc.add_local_candidate(Candidate::server_reflexive(mapped, base, "udp")?);
                    }
                    break;
                }
                Err(error) => self
                    .emit(json!({"kind":"iceerror","url":server.url,"reason":error.to_string()}))?,
            }
        }
        if relay.is_none() {
            if self.relay_only {
                return Err("No TURN allocation available".into());
            }
            rtc.add_local_candidate(Candidate::host(local, "udp")?)
                .ok_or("Invalid local candidate")?;
        }
        let mut peer = Peer {
            rtc,
            pending: None,
            offered: vec![],
            negotiated: vec![],
            audio: None,
            video: None,
            encoder: None,
            samples: 0,
            channels: HashMap::new(),
        };
        let mut incoming = None;
        let mut picture = None;
        let mut buf = [0u8; 4096];
        loop {
            if let Some((server, r)) = &mut relay {
                if !server.permitted(&self.broker) {
                    return Err("TURN permission revoked".into());
                }
                r.advance(&self.socket)?;
            }
            match rx.try_recv() {
                Ok(a) => {
                    let mut response = json!({"type":"response","token":a["token"]});
                    match peer.command(&a) {
                        Ok(data) => response["value"] = data,
                        Err(e) => response["error"] = json!(e.to_string()),
                    }
                    self.queue.upgrade().ok_or("Peer closed")?.push(response)?;
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    if let Some((_, r)) = &mut relay {
                        r.close(&self.socket);
                    }
                    peer.rtc.disconnect();
                    return Ok(());
                }
                Err(mpsc::TryRecvError::Empty) => {}
            }
            for mid in peer.negotiated.drain(..) {
                let Some(m) = peer.rtc.media(mid) else {
                    continue;
                };
                let video = m.kind() == MediaKind::Video;
                if m.direction().is_sending() {
                    let slot = if video {
                        &mut peer.video
                    } else {
                        &mut peer.audio
                    };
                    slot.get_or_insert(mid);
                }
                if m.direction().is_receiving() {
                    if video && picture.is_none() {
                        picture = Some((mid, video::Decoder::new()?));
                        self.emit(json!({"kind":"track","media":"video","mid":mid.to_string()}))?;
                    } else if !video && incoming.is_none() {
                        let decoder =
                            opus_pure::OpusDecoder::new(48000, 1).map_err(|e| e.to_string())?;
                        incoming = Some((mid, decoder));
                        self.emit(json!({"kind":"track","media":"audio","mid":mid.to_string()}))?;
                    }
                }
            }
            match peer.rtc.poll_output()? {
                Output::Transmit(packet) => {
                    if self.permits(packet.destination) && packet.destination != local {
                        if let Some((_, r)) = &mut relay {
                            r.send(&self.socket, packet.destination, &packet.contents)?;
                        } else {
                            self.socket.send_to(&packet.contents, packet.destination)?;
                        }
                    }
                }
                Output::Event(event) => match event {
                    Event::MediaAdded(m) => peer.negotiated.push(m.mid),
                    Event::MediaData(frame) => {
                        if let Some((_, decoder)) =
                            picture.as_mut().filter(|(mid, _)| *mid == frame.mid)
                        {
                            if let Some(data) = decoder.decode(&frame.data, frame.time.as_micros())
                            {
                                self.emit(data)?;
                            }
                        }
                        if let Some((_, decoder)) =
                            incoming.as_mut().filter(|(mid, _)| *mid == frame.mid)
                        {
                            let mut samples = [0i16; 5760];
                            if let Ok(n) = decoder.decode_s16(&frame.data, 5760, &mut samples) {
                                let bytes = samples[..n]
                                    .iter()
                                    .flat_map(|s| s.to_le_bytes())
                                    .collect::<Vec<_>>();
                                self.emit(json!({"kind":"audio","timestamp":frame.time.as_micros(),"pcm":STANDARD.encode(bytes)}))?;
                            }
                        }
                    }
                    Event::Connected => self.emit(json!({"kind":"connected"}))?,
                    Event::ChannelOpen(cid, label) => {
                        let remote = peer.key(cid).is_none();
                        let id = peer.key(cid).unwrap_or_else(|| next_id() + 65536);
                        if remote && peer.channels.len() >= 16 {
                            return Err("Channel limit reached".into());
                        }
                        peer.channels.insert(id, cid);
                        let config = peer
                            .rtc
                            .channel(cid)
                            .and_then(|ch| ch.config().cloned())
                            .unwrap_or_default();
                        let stream = peer.rtc.direct_api().sctp_stream_id_by_channel_id(cid);
                        self.emit(json!({"kind":"open","id":id,"stream":stream,"remote":remote,"label":label,"ordered":config.ordered,"protocol":config.protocol}))?;
                    }
                    Event::ChannelData(data) => {
                        if let Some(id) = peer.key(data.id) {
                            self.emit(json!({"kind":"message","id":id,"binary":data.binary,"data":STANDARD.encode(data.data)}))?;
                        }
                    }
                    Event::ChannelClose(cid) => {
                        if let Some(id) = peer.key(cid) {
                            peer.channels.remove(&id);
                            self.emit(json!({"kind":"close","id":id}))?;
                        }
                    }
                    Event::IceConnectionStateChange(state) => self
                        .emit(json!({"kind":"ice","state":format!("{state:?}").to_lowercase()}))?,
                    _ => {}
                },
                Output::Timeout(next) => {
                    let wait = next
                        .saturating_duration_since(Instant::now())
                        .min(Duration::from_millis(10));
                    if !wait.is_zero() {
                        self.socket.set_read_timeout(Some(wait))?;
                        match self.socket.recv_from(&mut buf) {
                            Ok((n, source)) => {
                                let relayed;
                                let (source, data) = if let Some((_, r)) = &mut relay {
                                    let Some((from, bytes)) = r.receive(source, &buf[..n]) else {
                                        continue;
                                    };
                                    relayed = bytes;
                                    (from, relayed.as_slice())
                                } else {
                                    (source, &buf[..n])
                                };
                                if self.permits(source) {
                                    if let Ok(contents) = data.try_into() {
                                        peer.rtc.handle_input(Input::Receive(
                                            Instant::now(),
                                            Receive {
                                                source,
                                                destination: local,
                                                proto: Protocol::Udp,
                                                contents,
                                            },
                                        ))?;
                                    }
                                }
                                continue;
                            }
                            Err(e)
                                if matches!(
                                    e.kind(),
                                    std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                                ) => {}
                            Err(e) => return Err(e.into()),
                        }
                    }
                    peer.rtc.handle_input(Input::Timeout(Instant::now()))?;
                }
            }
        }
    }
}
