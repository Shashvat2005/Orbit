//! Explicit, bounded mDNS-SD discovery for private IPv4 LANs.
//!
//! Discovery only returns address candidates. It does not authenticate peers or
//! grant access. Limit each daemon to the requested IPv4 interface. Restart
//! registration after a local address change. No persistent discovery cache.

use std::collections::{BTreeMap, BTreeSet};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::{Duration, Instant};

use mdns_sd::{IfKind, ServiceDaemon, ServiceEvent, ServiceInfo};
use uuid::Uuid;

use crate::{Error, Result};

const SERVICE_TYPE: &str = "_orbit._tcp.local.";
const MAX_RESULTS: usize = 64;
const MAX_SERVICES: usize = 64;
const MIN_DISCOVERY_SECONDS: u8 = 1;
const MAX_DISCOVERY_SECONDS: u8 = 10;

fn scoped_daemon(ip: Ipv4Addr) -> Result<ServiceDaemon> {
    if !ip.is_private() {
        return Err(Error::Denied);
    }
    let daemon = ServiceDaemon::new().map_err(|_| Error::Network)?;
    if daemon.disable_interface(IfKind::All).is_err()
        || daemon
            .enable_interface(IfKind::Addr(IpAddr::V4(ip)))
            .is_err()
    {
        let _ = daemon.shutdown();
        return Err(Error::Network);
    }
    Ok(daemon)
}

/// An ephemeral mDNS advertisement. Dropping it withdraws the service and
/// shuts down its private daemon.
pub struct Advertisement {
    daemon: ServiceDaemon,
    fullname: String,
}

impl Advertisement {
    /// Advertise this endpoint on the interface owning a private IPv4 address.
    /// The service and host names are random for this process and carry no
    /// device identity or TXT metadata.
    pub fn start(address: SocketAddr) -> Result<Self> {
        let ip = match address {
            SocketAddr::V4(v4) if v4.port() != 0 && is_private_v4(*v4.ip()) => *v4.ip(),
            _ => return Err(Error::Denied),
        };

        let id = Uuid::new_v4().simple().to_string();
        let host = format!("{id}.local.");
        let service = ServiceInfo::new(
            SERVICE_TYPE,
            &id,
            &host,
            IpAddr::V4(ip),
            address.port(),
            Vec::<mdns_sd::TxtProperty>::new(),
        )
        .map_err(|_| Error::Network)?;
        let mut service = service;
        service.set_interfaces(vec![IfKind::Addr(IpAddr::V4(ip))]);

        let daemon = scoped_daemon(ip)?;
        let fullname = service.get_fullname().to_owned();
        if daemon.register(service).is_err() {
            let _ = daemon.shutdown();
            return Err(Error::Network);
        }
        Ok(Self { daemon, fullname })
    }
}

impl Drop for Advertisement {
    fn drop(&mut self) {
        if let Ok(receiver) = self.daemon.unregister(&self.fullname) {
            // Keep Drop bounded if the daemon is already stopping or unhealthy.
            let _ = receiver.recv_timeout(Duration::from_millis(250));
        }
        let _ = self.daemon.shutdown();
    }
}

/// Browse `_orbit._tcp.local.` for 1–10 seconds and return at most 64 unique
/// RFC1918 IPv4 socket addresses. Returned candidates are unauthenticated.
pub fn discover(ip: Ipv4Addr, seconds: u8) -> Result<Vec<SocketAddr>> {
    if !(MIN_DISCOVERY_SECONDS..=MAX_DISCOVERY_SECONDS).contains(&seconds) {
        return Err(Error::Limit);
    }

    let daemon = scoped_daemon(ip)?;
    let receiver = match daemon.browse(SERVICE_TYPE) {
        Ok(receiver) => receiver,
        Err(_) => {
            let _ = daemon.shutdown();
            return Err(Error::Network);
        }
    };

    let deadline = Instant::now() + Duration::from_secs(u64::from(seconds));
    let mut services: BTreeMap<String, Vec<SocketAddr>> = BTreeMap::new();
    loop {
        let now = Instant::now();
        if now >= deadline {
            break;
        }
        let wait = deadline.saturating_duration_since(now);
        match receiver.recv_timeout(wait) {
            Ok(ServiceEvent::ServiceResolved(service)) => {
                if service.port == 0 {
                    services.remove(&service.fullname);
                    continue;
                }
                let mut addresses: Vec<_> = service
                    .get_addresses_v4()
                    .into_iter()
                    .filter(|ip| is_private_v4(*ip))
                    .take(MAX_RESULTS)
                    .map(|ip| SocketAddr::new(IpAddr::V4(ip), service.port))
                    .collect();
                addresses.sort_unstable();
                addresses.dedup();
                if addresses.is_empty() {
                    services.remove(&service.fullname);
                } else if services.contains_key(&service.fullname) || services.len() < MAX_SERVICES
                {
                    services.insert(service.fullname.clone(), addresses);
                }
                if collect_candidates(&services).len() >= MAX_RESULTS {
                    break;
                }
            }
            Ok(ServiceEvent::ServiceRemoved(_, fullname)) => {
                services.remove(&fullname);
            }
            Ok(_) => {}
            Err(_) => break,
        }
    }

    let _ = daemon.stop_browse(SERVICE_TYPE);
    let _ = daemon.shutdown();
    Ok(collect_candidates(&services))
}

fn collect_candidates(services: &BTreeMap<String, Vec<SocketAddr>>) -> Vec<SocketAddr> {
    services
        .values()
        .flatten()
        .copied()
        .filter(|address| {
            matches!(address.ip(), IpAddr::V4(ip) if is_private_v4(ip)) && address.port() != 0
        })
        .collect::<BTreeSet<_>>()
        .into_iter()
        .take(MAX_RESULTS)
        .collect()
}

fn is_private_v4(ip: Ipv4Addr) -> bool {
    let [a, b, _, _] = ip.octets();
    matches!(a, 10) || (a == 172 && (16..=31).contains(&b)) || (a == 192 && b == 168)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_only_rfc1918_ipv4() {
        for ip in [
            Ipv4Addr::new(10, 0, 0, 1),
            Ipv4Addr::new(172, 16, 1, 1),
            Ipv4Addr::new(172, 31, 255, 254),
            Ipv4Addr::new(192, 168, 1, 10),
        ] {
            assert!(is_private_v4(ip));
        }
        for ip in [
            Ipv4Addr::LOCALHOST,
            Ipv4Addr::new(172, 15, 0, 1),
            Ipv4Addr::new(172, 32, 0, 1),
            Ipv4Addr::new(192, 167, 1, 1),
            Ipv4Addr::new(8, 8, 8, 8),
            Ipv4Addr::UNSPECIFIED,
        ] {
            assert!(!is_private_v4(ip));
        }
    }

    #[test]
    fn candidate_collection_filters_deduplicates_and_caps() {
        let mut services = BTreeMap::new();
        services.insert(
            "one".to_owned(),
            vec![
                "192.168.1.4:4000".parse().expect("literal address"),
                "8.8.8.8:4000".parse().expect("literal address"),
                "192.168.1.4:4000".parse().expect("literal address"),
            ],
        );
        services.insert(
            "two".to_owned(),
            (1..=80)
                .map(|last| SocketAddr::from(([10, 0, 0, last], 4000)))
                .collect(),
        );
        let found = collect_candidates(&services);
        assert_eq!(found.len(), MAX_RESULTS);
        assert!(found.contains(&"10.0.0.1:4000".parse().expect("literal address")));
        assert!(
            found
                .iter()
                .all(|addr| matches!(addr.ip(), IpAddr::V4(ip) if is_private_v4(ip)))
        );
        assert_eq!(found.iter().collect::<BTreeSet<_>>().len(), found.len());
    }

    #[test]
    fn rejects_invalid_advertisement_addresses_without_networking() {
        assert!(matches!(
            Advertisement::start("127.0.0.1:80".parse().expect("literal address")),
            Err(Error::Denied)
        ));
        assert!(matches!(
            Advertisement::start("192.168.1.2:0".parse().expect("literal address")),
            Err(Error::Denied)
        ));
        assert!(matches!(
            Advertisement::start("[2001:db8::1]:80".parse().expect("literal address")),
            Err(Error::Denied)
        ));
    }

    #[test]
    fn discovery_duration_is_bounded_without_networking() {
        assert!(matches!(
            discover(Ipv4Addr::LOCALHOST, 0),
            Err(Error::Limit)
        ));
        assert!(matches!(
            discover(Ipv4Addr::LOCALHOST, 11),
            Err(Error::Limit)
        ));
    }
}
