//! `_dubstudio._tcp.local` mDNS keşfi. mDNS engellenirse kullanıcı elle adres girebilir.

use dub_core::{CoreError, NodeId, Result};
use mdns_sd::{ServiceDaemon, ServiceEvent, ServiceInfo};
use std::net::UdpSocket;
use tokio::sync::mpsc;

pub const SERVICE_TYPE: &str = "_dubstudio._tcp.local.";
pub const PROTOCOL_VERSION: &str = "1";

#[derive(Clone, Debug, serde::Serialize, serde::Deserialize)]
pub struct DiscoveredPeer {
    pub node_id: NodeId,
    pub name: String,
    pub role: String,
    pub address: String,
    pub protocol_version: String,
    pub fingerprint: String,
}

pub struct Discovery {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Discovery {
    pub fn publish(
        node_id: NodeId,
        role: &str,
        name: &str,
        port: u16,
        fingerprint: &str,
    ) -> Result<Self> {
        let daemon = ServiceDaemon::new()
            .map_err(|e| CoreError::Engine(format!("mDNS başlatılamadı: {e}")))?;
        let props = [
            ("node_id", node_id.to_string()),
            ("proto_ver", PROTOCOL_VERSION.to_string()),
            ("role", role.to_string()),
            ("name", name.to_string()),
            ("cert_fp", fingerprint.to_string()),
        ];
        let info = ServiceInfo::new(
            SERVICE_TYPE,
            &format!("dub-{node_id}"),
            "dubstudio.local.",
            "",
            port,
            &props[..],
        )
        .map_err(|e| CoreError::Engine(format!("mDNS servisi geçersiz: {e}")))?
        .enable_addr_auto();
        let fullname = info.get_fullname().to_string();
        daemon
            .register(info)
            .map_err(|e| CoreError::Engine(format!("mDNS yayını: {e}")))?;
        Ok(Self { daemon, fullname })
    }

    pub fn browse() -> Result<mpsc::UnboundedReceiver<DiscoveredPeer>> {
        let daemon = ServiceDaemon::new()
            .map_err(|e| CoreError::Engine(format!("mDNS başlatılamadı: {e}")))?;
        let events = daemon
            .browse(SERVICE_TYPE)
            .map_err(|e| CoreError::Engine(format!("mDNS tarama: {e}")))?;
        let (tx, rx) = mpsc::unbounded_channel();
        std::thread::Builder::new()
            .name("dub-mdns-browse".into())
            .spawn(move || {
                while let Ok(event) = events.recv() {
                    if tx.is_closed() {
                        break;
                    }
                    if let ServiceEvent::ServiceResolved(info) = event {
                        let Some(node_id) = info.get_property_val_str("node_id")
                            .and_then(|s| NodeId::parse(s).ok()) else { continue };
                        let Some(ip) = info.get_addresses_v4().into_iter().next() else { continue };
                        let peer = DiscoveredPeer {
                            node_id,
                            name: info.get_property_val_str("name").unwrap_or("").to_string(),
                            role: info.get_property_val_str("role").unwrap_or("worker").to_string(),
                            address: format!("{ip}:{}", info.get_port()),
                            protocol_version: info.get_property_val_str("proto_ver")
                                .unwrap_or("").to_string(),
                            fingerprint: info.get_property_val_str("cert_fp")
                                .unwrap_or("").to_string(),
                        };
                        let _ = tx.send(peer);
                    }
                }
                let _ = daemon;
            })
            .map_err(CoreError::Io)?;
        Ok(rx)
    }

    pub fn shutdown(self) {
        let _ = self.daemon.unregister(&self.fullname);
    }
}

/// LAN üzerinde kullanılabilir IPv4 adresini bulur (bağlantı kurmadan soket yönlendirmesi).
pub fn local_address(port: u16) -> String {
    let addr = UdpSocket::bind("0.0.0.0:0")
        .ok()
        .and_then(|s| {
            s.connect("8.8.8.8:80").ok()?;
            s.local_addr().ok().map(|a| a.ip().to_string())
        })
        .unwrap_or_else(|| "127.0.0.1".to_string());
    format!("{addr}:{port}")
}
