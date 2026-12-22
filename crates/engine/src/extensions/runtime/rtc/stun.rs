//! UDP STUN binding discovery for granted servers. ICE connectivity checks
//! and authenticated peer traffic stay inside str0m.
use super::*;
use ring::rand::{SecureRandom, SystemRandom};
use std::net::{Ipv4Addr, ToSocketAddrs};

pub(super) struct Server {
    pub url: String,
    pub credentials: Option<(String, String)>,
    host: String,
    port: u16,
}

fn granted(b: &Broker, host: &str) -> bool {
    b.privacy.external_udp()
        && !b.proxy.requires_proxy()
        && wurl::Url::parse(&format!("https://{host}/")).is_ok_and(|u| b.permits(&u))
}

// Require an explicit manifest grant for private UDP endpoints. Reject
// unspecified, multicast, link-local and IPv4-mapped IPv6 destinations.
fn usable(b: &Broker, addr: SocketAddr) -> bool {
    use std::net::IpAddr::*;
    let private = match addr.ip() {
        V4(ip) if !ip.is_broadcast() && !ip.is_link_local() && ip.octets()[0] != 0 => {
            ip.is_private()
                || ip.is_loopback()
                || ip.octets()[0] == 100 && (64..128).contains(&ip.octets()[1])
        }
        V6(ip) if !ip.is_unicast_link_local() && ip.to_ipv4_mapped().is_none() => {
            ip.is_unique_local() || ip.is_loopback()
        }
        _ => return false,
    };
    if addr.port() < 1024 || addr.ip().is_multicast() || addr.ip().is_unspecified() {
        return false;
    }
    !private
        || b.hosts
            .iter()
            .any(|p| p.host == hostname(addr) && matches!(p.scheme.as_str(), "https" | "*"))
}
fn hostname(addr: SocketAddr) -> String {
    if addr.is_ipv6() {
        format!("[{}]", addr.ip())
    } else {
        addr.ip().to_string()
    }
}
pub(super) fn allowed(b: &Broker, addr: SocketAddr) -> bool {
    usable(b, addr) && granted(b, &hostname(addr))
}
impl Server {
    pub fn parse(b: &Broker, entry: &Value) -> Result<Self, String> {
        let url = entry
            .as_str()
            .or_else(|| entry["url"].as_str())
            .ok_or("Missing ICE URL")?;
        let (raw, credentials) = if let Some(raw) = url.strip_prefix("turn:") {
            let name = entry["username"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 512)
                .ok_or("Missing TURN username")?;
            let password = entry["credential"]
                .as_str()
                .filter(|s| !s.is_empty() && s.len() <= 1024)
                .ok_or("Missing TURN credential")?;
            (
                raw.strip_suffix("?transport=udp").unwrap_or(raw),
                Some((name.into(), password.into())),
            )
        } else {
            (
                url.strip_prefix("stun:")
                    .ok_or("Expected UDP STUN or TURN URL")?,
                None,
            )
        };
        let (host, port) = if raw.starts_with('[') {
            let (ip, suffix) = raw.split_once(']').ok_or("Invalid IPv6 server")?;
            let ip = ip[1..]
                .parse::<std::net::Ipv6Addr>()
                .map_err(|_| "Invalid IPv6 server")?;
            let port = if suffix.is_empty() {
                "3478"
            } else {
                suffix.strip_prefix(':').ok_or("Invalid ICE port")?
            };
            (format!("[{ip}]"), port)
        } else {
            let (host, port) = raw.split_once(':').unwrap_or((raw, "3478"));
            if host.is_empty()
                || host.len() > 253
                || !host
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || b".-".contains(&b))
            {
                return Err("Invalid ICE host".into());
            }
            (host.to_owned(), port)
        };
        let port = port
            .parse::<u16>()
            .ok()
            .filter(|p| *p >= 1024)
            .ok_or("Invalid ICE port")?;
        if !granted(b, &host) {
            return Err("ICE requires a matching HTTPS host grant and direct transport".into());
        }
        Ok(Self {
            url: url.into(),
            credentials,
            host,
            port,
        })
    }
    pub fn ipv6(&self) -> bool {
        self.host.starts_with('[')
    }
    pub fn permitted(&self, broker: &Weak<Broker>) -> bool {
        broker.upgrade().is_some_and(|b| granted(&b, &self.host))
    }
    pub fn resolve(
        &self,
        socket: &UdpSocket,
        broker: &Weak<Broker>,
    ) -> ResultOf<(SocketAddr, SocketAddr)> {
        let host = self.host.trim_matches(['[', ']']);
        let dest = (host, self.port)
            .to_socket_addrs()?
            .find(|a| a.is_ipv6() == self.ipv6())
            .ok_or("No compatible ICE address")?;
        {
            let b = broker.upgrade().ok_or("Extension closed")?;
            if !granted(&b, &self.host) || !usable(&b, dest) {
                return Err("ICE address denied".into());
            }
        }
        // Discover the interface without connecting the shared ICE socket.
        let probe = UdpSocket::bind(if self.ipv6() { "[::]:0" } else { "0.0.0.0:0" })?;
        probe.connect(dest)?;
        let local = SocketAddr::new(probe.local_addr()?.ip(), socket.local_addr()?.port());
        Ok((local, dest))
    }
    pub fn gather(
        &self,
        socket: &UdpSocket,
        broker: &Weak<Broker>,
    ) -> ResultOf<(SocketAddr, SocketAddr)> {
        let (local, dest) = self.resolve(socket, broker)?;
        let mut request = [0u8; 20];
        request[..8].copy_from_slice(&[0, 1, 0, 0, 0x21, 0x12, 0xa4, 0x42]);
        SystemRandom::new()
            .fill(&mut request[8..])
            .map_err(|_| "No random source")?;
        let mut buf = [0u8; 2048];
        for ms in [250, 500] {
            socket.send_to(&request, dest)?;
            let deadline = Instant::now() + Duration::from_millis(ms);
            while let Some(wait) = deadline.checked_duration_since(Instant::now()) {
                socket.set_read_timeout(Some(wait.max(Duration::from_millis(1))))?;
                match socket.recv_from(&mut buf) {
                    Ok((n, source)) if source == dest => {
                        if let Some(mapped) = mapped(&buf[..n], &request) {
                            if local.is_ipv6() == mapped.is_ipv6() {
                                return Ok((local, mapped));
                            }
                        }
                    }
                    Ok(_) => {}
                    Err(e)
                        if matches!(
                            e.kind(),
                            std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                        ) =>
                    {
                        break
                    }
                    Err(e) => return Err(e.into()),
                }
            }
        }
        Err("STUN binding timed out".into())
    }
}
fn mapped(msg: &[u8], request: &[u8; 20]) -> Option<SocketAddr> {
    if msg.len() < 20
        || msg[..2] != [1, 1]
        || msg[4..20] != request[4..20]
        || 20 + u16::from_be_bytes([msg[2], msg[3]]) as usize != msg.len()
    {
        return None;
    }
    let mut attrs = &msg[20..];
    while attrs.len() >= 4 {
        let kind = u16::from_be_bytes([attrs[0], attrs[1]]);
        let len = u16::from_be_bytes([attrs[2], attrs[3]]) as usize;
        let data = attrs.get(4..4 + len)?;
        if matches!(kind, 1 | 0x20) && len == 20 && data[1] == 2 {
            let mask = if kind == 0x20 {
                u128::from_be_bytes(request[4..20].try_into().ok()?)
            } else {
                0
            };
            let port = u16::from_be_bytes([data[2], data[3]]) ^ (mask >> 112) as u16;
            let ip =
                std::net::Ipv6Addr::from(u128::from_be_bytes(data[4..20].try_into().ok()?) ^ mask);
            return (port != 0
                && !ip.is_unspecified()
                && !ip.is_multicast()
                && ip.to_ipv4_mapped().is_none())
            .then_some(SocketAddr::new(ip.into(), port));
        }
        if matches!(kind, 1 | 0x20) && len == 8 && data[1] == 1 {
            let mask = if kind == 0x20 { 0x2112a442u32 } else { 0 };
            let port = u16::from_be_bytes([data[2], data[3]]) ^ (mask >> 16) as u16;
            let ip = Ipv4Addr::from(u32::from_be_bytes(data[4..8].try_into().ok()?) ^ mask);
            return (port != 0 && !ip.is_unspecified() && !ip.is_multicast() && !ip.is_broadcast())
                .then_some(SocketAddr::new(ip.into(), port));
        }
        attrs = attrs.get(4 + len.next_multiple_of(4)..)?;
    }
    None
}
