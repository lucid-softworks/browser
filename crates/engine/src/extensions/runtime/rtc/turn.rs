//! UDP TURN allocation, permission maintenance and peer datagram framing.
//! Authentication and transaction state are owned by turn-client-proto.
use super::*;
use turn_client_proto::{
    api::{Transmit, TurnConfig, TurnEvent, TurnPollRet, TurnRecvRet},
    prelude::TurnClientApi,
    stun::{types::TransportType::Udp, Instant as Time},
    types::TurnCredentials,
    udp::TurnClientUdp,
};

pub(super) struct Relay {
    client: TurnClientUdp,
    start: Instant,
    pub address: SocketAddr,
    permissions: BTreeSet<std::net::IpAddr>,
}
impl Relay {
    pub fn allocate(
        socket: &UdpSocket,
        local: SocketAddr,
        server: SocketAddr,
        user: &str,
        password: &str,
    ) -> ResultOf<Self> {
        let mut config = TurnConfig::new(TurnCredentials::new(user, password));
        if server.is_ipv6() {
            config.set_address_family(turn_client_proto::types::AddressFamily::IPV6);
        }
        let client = TurnClientUdp::allocate(local, server, config);
        let mut relay = Self {
            client,
            start: Instant::now(),
            address: local,
            permissions: Default::default(),
        };
        let mut buf = [0; 4096];
        socket.set_read_timeout(Some(Duration::from_millis(25)))?;
        while relay.start.elapsed() < Duration::from_secs(4) {
            relay.advance(socket)?;
            if relay.address != local {
                return Ok(relay);
            }
            match socket.recv_from(&mut buf) {
                Ok((n, from)) => {
                    relay.receive(from, &buf[..n]);
                }
                Err(e)
                    if matches!(
                        e.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) => {}
                Err(e) => return Err(e.into()),
            }
        }
        Err("TURN allocation timed out".into())
    }
    pub fn advance(&mut self, socket: &UdpSocket) -> ResultOf<()> {
        let now = Time::from_std(self.start);
        if matches!(self.client.poll(now), TurnPollRet::Closed) {
            return Err("TURN session closed".into());
        }
        while let Some(tx) = self.client.poll_transmit(now) {
            if tx.to == self.client.remote_addr() {
                socket.send_to(tx.data.as_ref(), tx.to)?;
            }
        }
        while let Some(event) = self.client.poll_event() {
            match event {
                TurnEvent::AllocationCreated(Udp, addr)
                    if addr.is_ipv4() == self.client.local_addr().is_ipv4() =>
                {
                    self.address = addr
                }
                TurnEvent::AllocationCreateFailed(_) => return Err("TURN allocation denied".into()),
                TurnEvent::PermissionCreateFailed(_, ip) => {
                    self.permissions.remove(&ip);
                }
                _ => {}
            }
        }
        Ok(())
    }
    pub fn send(&mut self, socket: &UdpSocket, dest: SocketAddr, bytes: &[u8]) -> ResultOf<()> {
        let now = Time::from_std(self.start);
        if !self.client.have_permission(Udp, dest.ip()) {
            if self.permissions.insert(dest.ip()) {
                self.client.create_permission(Udp, dest.ip(), now)?;
            }
            // ICE retransmits its binding check once the permission is active.
            return Ok(());
        }
        if let Some(tx) = self.client.send_to(Udp, dest, bytes, now)? {
            let tx = tx.build();
            if tx.to == self.client.remote_addr() {
                socket.send_to(&tx.data, tx.to)?;
            }
        }
        Ok(())
    }
    pub fn receive(&mut self, from: SocketAddr, bytes: &[u8]) -> Option<(SocketAddr, Vec<u8>)> {
        if from != self.client.remote_addr() {
            return None;
        }
        let rx = Transmit {
            from,
            to: self.client.local_addr(),
            data: bytes,
            transport: Udp,
        };
        match self.client.recv(rx, Time::from_std(self.start)) {
            TurnRecvRet::PeerData(d) => Some((d.peer, d.data().to_vec())),
            _ => None,
        }
    }
    pub fn close(&mut self, socket: &UdpSocket) {
        let _ = self.client.delete(Time::from_std(self.start));
        let _ = self.advance(socket);
    }
}
