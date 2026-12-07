//! Local IPv4/ULA listener hints for invites. Enumeration sends no traffic.
use std::collections::BTreeSet;
use std::net::{IpAddr, SocketAddr};

use network_interface::{NetworkInterface, NetworkInterfaceConfig};

pub fn local_lan_bootstrap_urls(listeners: &[String]) -> Vec<String> {
    let addresses = NetworkInterface::show()
        .unwrap_or_default()
        .into_iter()
        .filter(|interface| !interface.internal)
        .flat_map(|interface| interface.addr)
        .map(|address| address.ip())
        .filter(is_lan_address)
        .collect::<BTreeSet<_>>();
    synthesize(listeners, &addresses)
}

fn is_lan_address(address: &IpAddr) -> bool {
    match address {
        IpAddr::V4(ip) => ip.is_private(),
        // Link-local IPv6 needs an interface-local zone ID that cannot be
        // transplanted into another device's invite. ULA requires no zone ID.
        // Public IPv6 is handled separately by the optional assistance policy.
        IpAddr::V6(ip) => ip.is_unique_local(),
    }
}

fn synthesize(listeners: &[String], addresses: &BTreeSet<IpAddr>) -> Vec<String> {
    let mut urls = Vec::new();
    // Round-robin listeners so several virtual IPv4 interfaces cannot consume
    // the whole budget before a real ULA or the other transport is considered.
    for address_index in 0..8 {
        let mut found_candidate = false;
        for listener in listeners {
            let Some((scheme, authority)) = listener.split_once("://") else {
                continue;
            };
            if !matches!(scheme, "tcp" | "udp") {
                continue;
            }
            let Ok(bound) = authority.parse::<SocketAddr>() else {
                continue;
            };
            if bound.port() == 0 {
                continue;
            }
            let Some(address) = addresses
                .iter()
                .filter(|address| {
                    is_lan_address(address)
                        && address.is_ipv4() == bound.is_ipv4()
                        && (bound.ip().is_unspecified() || bound.ip() == **address)
                })
                .nth(address_index)
            else {
                continue;
            };
            found_candidate = true;
            let url = format!("{scheme}://{}", SocketAddr::new(*address, bound.port()));
            if !urls.contains(&url) {
                urls.push(url);
            }
            if urls.len() == 8 {
                return urls;
            }
        }
        if !found_candidate {
            break;
        }
    }
    urls
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_real_private_ipv4_listener_ports_are_advertised() {
        let addresses = [
            "192.168.10.123",
            "10.1.2.3",
            "127.0.0.1",
            "198.18.0.1",
            "169.254.1.1",
        ]
        .map(|s| s.parse().unwrap())
        .into_iter()
        .collect();
        let listeners = [
            "tcp://0.0.0.0:6744",
            "udp://192.168.10.123:59218",
            "tcp://127.0.0.1:1000",
            "tcp://[::]:2000",
            "tcp://0.0.0.0:0",
            "tcp://0.0.0.0:6744",
            "ws://0.0.0.0:3000",
            "tcp://0.0.0.0:4/path",
        ]
        .map(String::from);
        assert_eq!(
            synthesize(&listeners, &addresses),
            [
                "tcp://10.1.2.3:6744",
                "udp://192.168.10.123:59218",
                "tcp://192.168.10.123:6744"
            ]
        );
    }

    #[test]
    fn ula_listeners_work_without_global_ipv6_or_ipv4() {
        let addresses = ["fd12:3456::5", "fe80::5", "::1", "240e::5"]
            .map(|s| s.parse().unwrap())
            .into_iter()
            .collect();
        let listeners = [
            "tcp://[::]:12001",
            "udp://[::]:12002",
            "tcp://0.0.0.0:12003",
            "tcp://[fd12:3456::6]:12004",
        ]
        .map(String::from);
        assert_eq!(
            synthesize(&listeners, &addresses),
            ["tcp://[fd12:3456::5]:12001", "udp://[fd12:3456::5]:12002"]
        );
    }

    #[test]
    fn local_hint_budget_keeps_both_families_and_transports() {
        let mut addresses: BTreeSet<IpAddr> = (1..=12)
            .map(|suffix| format!("192.168.1.{suffix}").parse().unwrap())
            .collect();
        addresses.insert("fd12::1".parse().unwrap());
        let listeners = [
            "tcp://0.0.0.0:12001",
            "udp://0.0.0.0:12002",
            "tcp://[::]:12003",
            "udp://[::]:12004",
        ]
        .map(String::from);
        let urls = synthesize(&listeners, &addresses);
        assert_eq!(urls.len(), 8);
        assert!(urls.contains(&"tcp://[fd12::1]:12003".into()));
        assert!(urls.contains(&"udp://[fd12::1]:12004".into()));
        assert!(urls.contains(&"tcp://192.168.1.1:12001".into()));
        assert!(urls.contains(&"udp://192.168.1.1:12002".into()));
    }
}
