//! LAN discovery for Dahua NVRs (DHIP multicast + optional `/24` TCP/`/cap.js` scan).

use crate::http::send_unauthenticated_get;
use crate::types::DiscoveredNvr;
use socket2::{Domain, Protocol, Socket, Type};
use std::collections::BTreeMap;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::sync::Arc;
use std::time::Duration;
use tokio::net::TcpStream;
use tokio::sync::Semaphore;
use tokio::task::JoinSet;

const DHIP_MULTICAST_ADDR: Ipv4Addr = Ipv4Addr::new(239, 255, 255, 251);
const DHIP_MULTICAST_PORT: u16 = 37810;

#[derive(Default)]
pub(crate) struct CapJsInfo {
    pub device_type: Option<String>,
    pub http_port: Option<u16>,
    pub rtsp_port: Option<u16>,
    pub tcp_port: Option<u16>,
}

/// Discover Dahua NVRs on the local network.
///
/// 1. Sends a DHIP multicast probe to `239.255.255.251:37810` (best-effort; Wi-Fi APs often drop multicast).
/// 2. Scans `<subnet_prefix>.1..=254` (or an auto-detected private `/24` LAN subnet when `subnet_prefix` is `None`)
///    for TCP port `37777` + `80` and inspects unauthenticated `/cap.js`.
pub async fn discover_nvrs(subnet_prefix: Option<&str>, timeout: Duration) -> Vec<DiscoveredNvr> {
    let mut by_ip: BTreeMap<String, DiscoveredNvr> = BTreeMap::new();

    if let Ok(mcast_hits) = tokio::task::spawn_blocking(move || dhip_multicast_probe(timeout)).await {
        for hit in mcast_hits {
            by_ip.insert(hit.ip.clone(), hit);
        }
    }

    let prefix = subnet_prefix
        .map(str::to_string)
        .or_else(infer_private_subnet_prefix);

    if let Some(prefix) = prefix {
        let tcp_hits = scan_subnet(&prefix, Duration::from_millis(450)).await;
        for hit in tcp_hits {
            by_ip
                .entry(hit.ip.clone())
                .and_modify(|existing| {
                    if existing.device_type.is_none() {
                        existing.device_type = hit.device_type.clone();
                    }
                    if !existing.source.contains(&hit.source) {
                        existing.source = format!("{}+{}", existing.source, hit.source);
                    }
                })
                .or_insert(hit);
        }
    }

    by_ip.into_values().collect()
}

fn dhip_multicast_probe(timeout: Duration) -> Vec<DiscoveredNvr> {
    let mut found = Vec::new();
    let socket = match Socket::new(Domain::IPV4, Type::DGRAM, Some(Protocol::UDP)) {
        Ok(s) => s,
        Err(_) => return found,
    };
    let _ = socket.set_reuse_address(true);
    let _ = socket.set_multicast_ttl_v4(2);
    if socket
        .bind(&SocketAddrV4::new(Ipv4Addr::UNSPECIFIED, 0).into())
        .is_err()
    {
        return found;
    }

    let local_ip = infer_local_ipv4().unwrap_or(Ipv4Addr::UNSPECIFIED);
    if !local_ip.is_unspecified() {
        let _ = socket.set_multicast_if_v4(&local_ip);
        let _ = socket.join_multicast_v4(&DHIP_MULTICAST_ADDR, &local_ip);
    }

    let payload = br#"{"method":"DHDiscover.search","params":{"mac":"","uni":1}}"#.to_vec();
    let mut pkt = Vec::with_capacity(32 + payload.len() + 1);
    let body_len = (payload.len() + 1) as u32;
    pkt.extend_from_slice(&32u32.to_le_bytes());
    pkt.extend_from_slice(b"DHIP");
    pkt.extend_from_slice(&0u32.to_le_bytes());
    pkt.extend_from_slice(&0u32.to_le_bytes());
    pkt.extend_from_slice(&body_len.to_le_bytes());
    pkt.extend_from_slice(&0u32.to_le_bytes());
    pkt.extend_from_slice(&body_len.to_le_bytes());
    pkt.extend_from_slice(&0u32.to_le_bytes());
    pkt.extend_from_slice(&payload);
    pkt.push(b'\n');

    let udp: UdpSocket = socket.into();
    let _ = udp.set_read_timeout(Some(timeout.min(Duration::from_secs(2))));
    if udp
        .send_to(&pkt, SocketAddrV4::new(DHIP_MULTICAST_ADDR, DHIP_MULTICAST_PORT))
        .is_err()
    {
        return found;
    }

    let mut buf = [0u8; 4096];
    while let Ok((len, addr)) = udp.recv_from(&mut buf) {
        if len <= 32 {
            continue;
        }
        let body = String::from_utf8_lossy(&buf[32..len]);
        if let Ok(val) = serde_json::from_str::<serde_json::Value>(&body) {
            let dev_type = val
                .pointer("/params/deviceInfo/DeviceType")
                .and_then(|v| v.as_str())
                .map(str::to_string);
            let ip = val
                .pointer("/params/deviceInfo/IPv4Address/IPAddress")
                .and_then(|v| v.as_str())
                .map(str::to_string)
                .unwrap_or_else(|| addr.ip().to_string());
            let http_port = val
                .pointer("/params/deviceInfo/HttpPort")
                .and_then(|v| v.as_u64())
                .map(|p| p as u16)
                .unwrap_or(80);
            found.push(DiscoveredNvr {
                ip,
                http_port,
                rtsp_port: 554,
                tcp_port: 37777,
                device_type: dev_type,
                source: "dhip-multicast".into(),
            });
        }
    }

    found
}

async fn scan_subnet(prefix: &str, probe_timeout: Duration) -> Vec<DiscoveredNvr> {
    let sem = Arc::new(Semaphore::new(64));
    let mut set = JoinSet::new();

    for host_octet in 1u8..=254 {
        let ip = format!("{prefix}.{host_octet}");
        let sem = Arc::clone(&sem);
        set.spawn(async move {
            let _permit = sem.acquire().await.ok()?;
            let tcp_37777 = tcp_open(&ip, 37777, probe_timeout).await;
            let http_80 = tcp_open(&ip, 80, probe_timeout).await;
            if !tcp_37777 && !http_80 {
                return None;
            }

            let cap = if http_80 {
                fetch_cap_js(&ip, 80, Duration::from_secs(2)).await
            } else {
                None
            };

            if tcp_37777 || cap.is_some() {
                let rtsp_554 = tcp_open(&ip, 554, probe_timeout).await;
                let cap_info = cap.unwrap_or_default();
                Some(DiscoveredNvr {
                    ip,
                    http_port: cap_info.http_port.unwrap_or(80),
                    rtsp_port: cap_info.rtsp_port.unwrap_or(if rtsp_554 { 554 } else { 554 }),
                    tcp_port: cap_info.tcp_port.unwrap_or(37777),
                    device_type: cap_info.device_type,
                    source: "lan-scan".into(),
                })
            } else {
                None
            }
        });
    }

    let mut out = Vec::new();
    while let Some(res) = set.join_next().await {
        if let Ok(Some(nvr)) = res {
            out.push(nvr);
        }
    }
    out
}

async fn tcp_open(ip: &str, port: u16, timeout: Duration) -> bool {
    tokio::time::timeout(timeout, TcpStream::connect(format!("{ip}:{port}")))
        .await
        .map(|r| r.is_ok())
        .unwrap_or(false)
}

pub(crate) async fn fetch_cap_js(ip: &str, port: u16, timeout: Duration) -> Option<CapJsInfo> {
    let (status, body) = send_unauthenticated_get(ip, port, "/cap.js", timeout)
        .await
        .ok()?;
    if !status.is_success() {
        return None;
    }
    let text = String::from_utf8_lossy(&body);
    if !text.contains("devType") && !text.contains("capTcpPort") {
        return None;
    }
    Some(parse_cap_js(&text))
}

fn parse_cap_js(text: &str) -> CapJsInfo {
    let mut info = CapJsInfo::default();
    for line in text.lines() {
        let l = line.trim();
        if let Some(val) = extract_js_var(l, "devType") {
            info.device_type = Some(val);
        } else if let Some(val) = extract_js_var(l, "rtspport") {
            info.rtsp_port = val.parse().ok();
        } else if let Some(val) = extract_js_var(l, "capTcpPort") {
            info.tcp_port = val.parse().ok();
        } else if let Some(val) = extract_js_var(l, "httpPort") {
            info.http_port = val.parse().ok();
        }
    }
    info
}

fn extract_js_var(line: &str, name: &str) -> Option<String> {
    let rest = line.strip_prefix("var ")?.trim_start();
    let rest = rest.strip_prefix(name)?.trim_start();
    let rest = rest.strip_prefix('=')?.trim();
    let clean = rest
        .trim_end_matches(';')
        .trim()
        .trim_matches('\'')
        .trim_matches('"')
        .trim();
    if clean.is_empty() {
        None
    } else {
        Some(clean.to_string())
    }
}

fn infer_local_ipv4() -> Option<Ipv4Addr> {
    let sock = UdpSocket::bind("0.0.0.0:0").ok()?;
    sock.connect("192.168.1.1:80").ok()?;
    match sock.local_addr().ok()?.ip() {
        std::net::IpAddr::V4(v4) if !v4.is_loopback() => Some(v4),
        _ => None,
    }
}

fn infer_private_subnet_prefix() -> Option<String> {
    let v4 = infer_local_ipv4()?;
    let o = v4.octets();
    let is_private =
        o[0] == 10 || (o[0] == 172 && (16..=31).contains(&o[1])) || (o[0] == 192 && o[1] == 168);
    if is_private {
        Some(format!("{}.{}.{}", o[0], o[1], o[2]))
    } else {
        None
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_real_cap_js_payload() {
        let cap = "\
var talkTypes='1&2&4&';\n\
var devType='DHI-NVR4108HS-8P-AI/ANZ';\n\
var rtspport = 554;\n\
var capTcpPort = 37777;\n\
var httpPort = 80;\n";
        let info = parse_cap_js(cap);
        assert_eq!(
            info.device_type.as_deref(),
            Some("DHI-NVR4108HS-8P-AI/ANZ")
        );
        assert_eq!(info.rtsp_port, Some(554));
        assert_eq!(info.tcp_port, Some(37777));
        assert_eq!(info.http_port, Some(80));
    }
}
