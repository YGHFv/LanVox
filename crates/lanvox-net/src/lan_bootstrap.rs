//! Local IPv4 listener hints for invites. Enumerating interfaces sends no traffic.
use std::collections::BTreeSet;
use std::net::Ipv4Addr;

use network_interface::{NetworkInterface, NetworkInterfaceConfig};

pub fn local_lan_bootstrap_urls(listeners: &[String]) -> Vec<String> {
    let addresses = NetworkInterface::show()
        .unwrap_or_default()
        .into_iter()
        .filter(|interface| !interface.internal)
        .flat_map(|interface| interface.addr)
        .filter_map(|address| match address.ip() {
            std::net::IpAddr::V4(ip) if ip.is_private() => Some(ip),
            _ => None,
        })
        .collect::<BTreeSet<_>>();
    synthesize(listeners, &addresses)
}

fn synthesize(listeners: &[String], addresses: &BTreeSet<Ipv4Addr>) -> Vec<String> {
    let mut urls = Vec::new();
    for listener in listeners {
        let Some((scheme, authority)) = listener.split_once("://") else {
            continue;
        };
        if !matches!(scheme, "tcp" | "udp") {
            continue;
        }
        let Some((host, port)) = authority.rsplit_once(':') else {
            continue;
        };
        let (Ok(host), Ok(port)) = (host.parse::<Ipv4Addr>(), port.parse::<u16>()) else {
            continue;
        };
        if port == 0 {
            continue;
        }
        for address in addresses {
            if !address.is_private() || (!host.is_unspecified() && host != *address) {
                continue;
            }
            let url = format!("{scheme}://{address}:{port}");
            if !urls.contains(&url) {
                urls.push(url);
            }
            if urls.len() == 8 {
                return urls;
            }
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
                "tcp://192.168.10.123:6744",
                "udp://192.168.10.123:59218"
            ]
        );
    }
}
