//! Native public-IPv6 discovery and bounded EasyTier bootstrap hints.
//!
//! A global address is a capability hint, not an inbound reachability test:
//! host/router firewalls can still prevent peers from dialing a listener.
//! Discovery never opens sockets, changes firewall rules, or contacts a server.

#[cfg(any(windows, target_os = "linux", target_os = "android", test))]
use std::collections::BTreeSet;
use std::net::Ipv6Addr;
#[cfg(any(target_os = "android", test))]
use std::sync::{OnceLock, RwLock};
#[cfg(any(target_os = "android", test))]
use std::time::{Duration, Instant};

use serde::{Deserialize, Serialize};

use crate::NetError;

#[cfg(any(windows, target_os = "linux", target_os = "android", test))]
const MAX_GLOBAL_ADDRS: usize = 8;
const MAX_ASSIST_URLS: usize = 8;
const MAX_BOOTSTRAP_PEERS: usize = 24;
const MAX_BOOTSTRAP_URL_LEN: usize = 2048;

/// Accept native `2000::/3` unicast addresses, excluding special-use prefixes
/// unsuitable for public assistance (documentation, Teredo, benchmarks, ORCHID,
/// ORCHIDv2, and legacy 6to4). All local, mapped, and multicast ranges are outside
/// `2000::/3` and are rejected before considering those exceptions.
pub fn is_global_unicast_ipv6(addr: Ipv6Addr) -> bool {
    let segments = addr.segments();
    if segments[0] & 0xe000 != 0x2000 || segments[0] == 0x2002 {
        return false;
    }
    if segments[0] == 0x2001 {
        return !(matches!(segments[1], 0 | 0x0db8)
            || (segments[1] == 2 && segments[2] == 0)
            || matches!(segments[1] & 0xfff0, 0x0010 | 0x0020));
    }
    true
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Ipv6Capabilities {
    pub has_public_ipv6: bool,
    /// Canonical IPv6 literals, lexically sorted, unique, and limited to eight.
    pub global_ipv6_addrs: Vec<String>,
    /// Local addressing permits assistance; remote reachability is not guaranteed.
    pub can_assist_peers: bool,
}

#[cfg(any(windows, target_os = "linux", target_os = "android", test))]
impl Ipv6Capabilities {
    fn from_addrs(addrs: impl IntoIterator<Item = Ipv6Addr>) -> Self {
        let mut global = BTreeSet::new();
        for addr in addrs
            .into_iter()
            .filter(|addr| is_global_unicast_ipv6(*addr))
        {
            global.insert(addr.to_string());
            if global.len() > MAX_GLOBAL_ADDRS {
                global.pop_last();
            }
        }
        let has_public_ipv6 = !global.is_empty();
        Self {
            has_public_ipv6,
            global_ipv6_addrs: global.into_iter().collect(),
            can_assist_peers: has_public_ipv6,
        }
    }
}

#[cfg(any(target_os = "android", test))]
const PLATFORM_IPV6_MAX_AGE: Duration = Duration::from_secs(15);
#[cfg(any(target_os = "android", test))]
static PLATFORM_IPV6: OnceLock<RwLock<Option<(Instant, Ipv6Capabilities)>>> = OnceLock::new();

/// Supply Android's current activeNetwork LinkProperties addresses. A fresh
/// platform snapshot is authoritative: getifaddrs may include inactive mobile
/// or IMS interfaces. An empty Vec records offline/no-GUA state. Only strictly
/// filtered GUA addresses are retained, and snapshots expire after 15 seconds.
#[cfg(any(target_os = "android", test))]
pub fn set_platform_ipv6_addresses(addresses: Vec<Ipv6Addr>) -> Ipv6Capabilities {
    let capabilities = Ipv6Capabilities::from_addrs(addresses);
    let mut snapshot = PLATFORM_IPV6
        .get_or_init(|| RwLock::new(None))
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner());
    *snapshot = Some((Instant::now(), capabilities.clone()));
    capabilities
}

/// Invalidate a failed Android platform query. This differs from a successful
/// empty/offline result, which must be recorded with the setter above.
#[cfg(any(target_os = "android", test))]
pub fn clear_platform_ipv6_addresses() {
    *PLATFORM_IPV6
        .get_or_init(|| RwLock::new(None))
        .write()
        .unwrap_or_else(|poisoned| poisoned.into_inner()) = None;
}

#[cfg(any(target_os = "android", test))]
fn with_platform_ipv6_snapshot(
    native: Ipv6Capabilities,
    snapshot: Option<&(Instant, Ipv6Capabilities)>,
    now: Instant,
) -> Ipv6Capabilities {
    snapshot
        .filter(|(updated, _)| now.saturating_duration_since(*updated) <= PLATFORM_IPV6_MAX_AGE)
        .map(|(_, capabilities)| capabilities.clone())
        .unwrap_or(native)
}

/// Enumerate preferred local public IPv6 addresses without network I/O.
/// Missing/unsupported platform facilities return an empty capability snapshot.
pub fn probe_local_ipv6() -> Ipv6Capabilities {
    #[cfg(windows)]
    {
        windows::probe()
    }
    #[cfg(target_os = "android")]
    {
        // Android apps cannot read /proc/net/if_inet6. Bionic getifaddrs is
        // available from our minSdk 24 and enumerates addresses via the OS API.
        use network_interface::NetworkInterfaceConfig;
        let addresses = network_interface::NetworkInterface::show()
            .unwrap_or_default()
            .into_iter()
            .filter(|interface| !interface.internal)
            .flat_map(|interface| interface.addr)
            .filter_map(|address| match address.ip() {
                std::net::IpAddr::V6(ip) => Some(ip),
                _ => None,
            });
        let native = Ipv6Capabilities::from_addrs(addresses);
        let snapshot = PLATFORM_IPV6
            .get_or_init(|| RwLock::new(None))
            .read()
            .unwrap_or_else(|poisoned| poisoned.into_inner());
        with_platform_ipv6_snapshot(native, snapshot.as_ref(), Instant::now())
    }
    #[cfg(target_os = "linux")]
    {
        std::fs::read_to_string("/proc/net/if_inet6")
            .map(|contents| parse_proc_net_if_inet6(&contents))
            .unwrap_or_default()
    }
    #[cfg(not(any(windows, target_os = "linux", target_os = "android")))]
    {
        Ipv6Capabilities::default()
    }
}

/// Validate a bare TCP/UDP endpoint, with no credentials, zone ID, path, query,
/// or fragment. Schemes are case-insensitive; output uses canonical literals.
pub fn validate_ipv6_assist_url(url: &str) -> Result<String, NetError> {
    let (scheme, addr, port) = parse_ipv6_transport_url(url)
        .filter(|(_, addr, _)| is_global_unicast_ipv6(*addr))
        .ok_or_else(|| {
            NetError::Backend(
                "IPv6 assist URL requires udp://[global_ipv6]:port or tcp://[global_ipv6]:port with a nonzero port"
                    .into(),
            )
        })?;
    Ok(format!("{scheme}://[{addr}]:{port}"))
}

/// Use actual, nonzero listener ports, expanding only IPv6 wildcards. An IPv4
/// wildcard is not evidence of an IPv6 listener and must never be advertised as one.
/// Interleave listeners for each address so a host with many public addresses
/// does not spend the entire hint budget on TCP and silently lose UDP (or the
/// reverse). At most eight unique URLs are returned.
pub fn synthesize_ipv6_assist_urls(
    listen_urls: &[String],
    global_ipv6_addrs: &[Ipv6Addr],
) -> Vec<String> {
    let mut urls = Vec::new();
    for address_index in 0..MAX_ASSIST_URLS {
        let mut found_candidate = false;
        for listener in listen_urls {
            let Some((scheme, host, port)) = parse_ipv6_transport_url(listener) else {
                continue;
            };
            let addr = if host.is_unspecified() {
                global_ipv6_addrs
                    .iter()
                    .filter(|addr| is_global_unicast_ipv6(**addr))
                    .nth(address_index)
                    .copied()
            } else {
                (address_index == 0 && is_global_unicast_ipv6(host)).then_some(host)
            };
            let Some(addr) = addr else { continue };
            found_candidate = true;
            push_unique(&mut urls, format!("{scheme}://[{addr}]:{port}"));
            if urls.len() == MAX_ASSIST_URLS {
                return urls;
            }
        }
        if !found_candidate {
            break;
        }
    }
    urls
}

/// Keep base peers first, then append validated public-IPv6 hints. Existing base
/// transports (including WS/WSS/WG/QUIC) remain the backend's responsibility to
/// validate; blank, oversized, or control-character-containing entries are dropped.
/// Order and the first spelling are preserved, with case-insensitive deduplication
/// and a total limit of 24 entries.
pub fn merge_bootstrap_peers_with_ipv6_assist(
    base_peers: &[String],
    ipv6_assist_urls: &[String],
) -> Vec<String> {
    let mut peers = Vec::new();
    for peer in base_peers {
        let peer = peer.trim();
        if peer.is_empty()
            || peer.len() > MAX_BOOTSTRAP_URL_LEN
            || peer.chars().any(char::is_control)
        {
            continue;
        }
        push_unique(&mut peers, peer.to_owned());
        if peers.len() == MAX_BOOTSTRAP_PEERS {
            return peers;
        }
    }
    for url in ipv6_assist_urls {
        if let Ok(url) = validate_ipv6_assist_url(url.trim()) {
            push_unique(&mut peers, url);
            if peers.len() == MAX_BOOTSTRAP_PEERS {
                break;
            }
        }
    }
    peers
}

fn push_unique(urls: &mut Vec<String>, url: String) {
    if !urls
        .iter()
        .any(|existing| existing.eq_ignore_ascii_case(&url))
    {
        urls.push(url);
    }
}

// Shared grammar for assist URLs and actual listeners. Wildcard hosts are parsed
// here but accepted only by synthesis; validation additionally requires a GUA.
fn parse_ipv6_transport_url(url: &str) -> Option<(&'static str, Ipv6Addr, u16)> {
    // Even a full IPv6 literal with a dotted tail and five-digit port fits in 64
    // bytes. Bound untrusted hints before parsing or allocating anything.
    if url.len() > 64 {
        return None;
    }
    let (scheme, authority) = url.split_once("://")?;
    let scheme = if scheme.eq_ignore_ascii_case("udp") {
        "udp"
    } else if scheme.eq_ignore_ascii_case("tcp") {
        "tcp"
    } else {
        return None;
    };
    let (host, port) = authority.strip_prefix('[')?.split_once("]:")?;
    if port.is_empty() || port.len() > 5 || !port.bytes().all(|byte| byte.is_ascii_digit()) {
        return None;
    }
    let port: u16 = port.parse().ok()?;
    (port != 0).then_some((scheme, host.parse().ok()?, port))
}

#[cfg(any(target_os = "linux", test))]
fn parse_proc_net_if_inet6(contents: &str) -> Ipv6Capabilities {
    Ipv6Capabilities::from_addrs(contents.lines().filter_map(|line| {
        // /proc/net/if_inet6: address, index, prefix length, scope, flags, name.
        let mut fields = line.split_whitespace();
        let literal = fields.next()?;
        let index = u32::from_str_radix(fields.next()?, 16).ok()?;
        let prefix = u8::from_str_radix(fields.next()?, 16).ok()?;
        let scope = u8::from_str_radix(fields.next()?, 16).ok()?;
        let flags = u32::from_str_radix(fields.next()?, 16).ok()?;
        let name = fields.next()?;
        // IFA_F_OPTIMISTIC | DADFAILED | DEPRECATED | TENTATIVE. Temporary
        // (privacy) and permanent addresses are both usable once preferred.
        if fields.next().is_some()
            || index == 0
            || prefix > 128
            || scope != 0
            || flags & (0x04 | 0x08 | 0x20 | 0x40) != 0
            || name == "lo"
            || literal.len() != 32
            || !literal.bytes().all(|byte| byte.is_ascii_hexdigit())
        {
            return None;
        }
        Some(Ipv6Addr::from(u128::from_str_radix(literal, 16).ok()?))
    }))
}

#[cfg(windows)]
mod windows {
    use std::ffi::c_void;
    use std::mem::size_of;
    use std::ptr;

    use super::{Ipv6Addr, Ipv6Capabilities};

    const AF_INET6: u32 = 23;
    const ERROR_BUFFER_OVERFLOW: u32 = 111;
    const IF_OPER_STATUS_UP: u32 = 1;
    const IF_TYPE_SOFTWARE_LOOPBACK: u32 = 24;
    const IP_DAD_STATE_PREFERRED: i32 = 4;
    const MAX_BUFFER_BYTES: usize = 1024 * 1024;
    const MAX_ATTEMPTS: usize = 3;

    // SDK-compatible prefixes of IP_ADAPTER_ADDRESSES_LH and
    // IP_ADAPTER_UNICAST_ADDRESS_LH. Their initial (Length, IfIndex/Flags) union
    // contains a u64, hence explicit 8-byte alignment even on 32-bit Windows.
    // Only fields through OperStatus / DadState are needed; Length is checked
    // before using them, so no assumption is made about later SDK extensions.
    #[repr(C, align(8))]
    #[derive(Clone, Copy)]
    struct AdapterAddresses {
        length: u32,
        _if_index: u32,
        next: *const AdapterAddresses,
        _adapter_name: *const u8,
        first_unicast: *const UnicastAddress,
        _first_anycast: *const c_void,
        _first_multicast: *const c_void,
        _first_dns_server: *const c_void,
        _dns_suffix: *const u16,
        _description: *const u16,
        _friendly_name: *const u16,
        _physical_address: [u8; 8],
        _physical_address_length: u32,
        _flags: u32,
        _mtu: u32,
        if_type: u32,
        oper_status: u32,
    }

    #[repr(C, align(8))]
    #[derive(Clone, Copy)]
    struct UnicastAddress {
        length: u32,
        _flags: u32,
        next: *const UnicastAddress,
        address: SocketAddress,
        _prefix_origin: i32,
        _suffix_origin: i32,
        dad_state: i32,
    }

    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SocketAddress {
        sockaddr: *const SockaddrIn6,
        length: i32,
    }

    // SOCKADDR_IN6: the address is stored as network-order bytes. Scope IDs are
    // deliberately not advertised; assistance accepts only global literals.
    #[repr(C)]
    #[derive(Clone, Copy)]
    struct SockaddrIn6 {
        family: u16,
        _port: u16,
        _flow_info: u32,
        addr: [u8; 16],
        _scope_id: u32,
    }

    #[link(name = "iphlpapi")]
    unsafe extern "system" {
        fn GetAdaptersAddresses(
            family: u32,
            flags: u32,
            reserved: *const c_void,
            adapter_addresses: *mut AdapterAddresses,
            size_pointer: *mut u32,
        ) -> u32;
    }

    // Vec owns and frees the allocation on every retry/return. u64 storage gives
    // the native linked-list records their required alignment, unlike Vec<u8>.
    struct AdapterBuffer {
        words: Vec<u64>,
    }

    impl AdapterBuffer {
        fn new(bytes: usize) -> Self {
            Self {
                words: vec![0; bytes.div_ceil(size_of::<u64>())],
            }
        }

        fn byte_len(&self) -> usize {
            self.words.len() * size_of::<u64>()
        }

        fn contains<T>(&self, pointer: *const T) -> bool {
            (pointer as usize)
                .checked_sub(self.words.as_ptr() as usize)
                .and_then(|offset| offset.checked_add(size_of::<T>()))
                .is_some_and(|end| end <= self.byte_len())
        }

        fn capabilities(&self) -> Ipv6Capabilities {
            let mut addresses = Vec::new();
            let mut adapter = self.words.as_ptr().cast::<AdapterAddresses>();
            // In addition to range checks, a shared walk budget bounds malformed
            // cyclic lists. A valid record consumes at least eight buffer bytes.
            let mut remaining = self.byte_len() / size_of::<u64>();
            while remaining > 0 && self.contains(adapter) {
                remaining -= 1;
                // SAFETY: adapter's entire C-layout prefix is inside the live,
                // initialized allocation (contains above). Fields contain only
                // integers/raw pointers, and read_unaligned requires no alignment.
                // The buffer is immutable throughout this walk.
                let record = unsafe { adapter.read_unaligned() };
                if (record.length as usize) < size_of::<AdapterAddresses>() {
                    break;
                }
                if record.oper_status == IF_OPER_STATUS_UP
                    && record.if_type != IF_TYPE_SOFTWARE_LOOPBACK
                {
                    let mut unicast = record.first_unicast;
                    while remaining > 0 && self.contains(unicast) {
                        remaining -= 1;
                        // SAFETY: the range check covers this C-layout prefix in
                        // our still-owned buffer; all field bit patterns are valid.
                        // read_unaligned also tolerates malformed alignment.
                        let record = unsafe { unicast.read_unaligned() };
                        if (record.length as usize) < size_of::<UnicastAddress>() {
                            break;
                        }
                        if record.dad_state == IP_DAD_STATE_PREFERRED
                            && record.address.length >= size_of::<SockaddrIn6>() as i32
                            && self.contains(record.address.sockaddr)
                        {
                            // SAFETY: the socket length and buffer range both
                            // cover SOCKADDR_IN6. It has only integer/byte fields,
                            // is read unaligned, and its backing buffer is alive.
                            let socket = unsafe { record.address.sockaddr.read_unaligned() };
                            if u32::from(socket.family) == AF_INET6 {
                                addresses.push(Ipv6Addr::from(socket.addr));
                            }
                        }
                        unicast = record.next;
                    }
                }
                adapter = record.next;
            }
            Ipv6Capabilities::from_addrs(addresses)
        }
    }

    pub(super) fn probe() -> Ipv6Capabilities {
        probe_with(|buffer, size| {
            // GAA_FLAG_SKIP_ANYCAST | SKIP_MULTICAST | SKIP_DNS_SERVER |
            // SKIP_FRIENDLY_NAME; unicast addresses are intentionally included.
            let flags = 0x02 | 0x04 | 0x08 | 0x20;
            // SAFETY: this is the documented Win32 system ABI. The aligned Vec
            // allocation is writable for exactly `*size` bytes, remains alive for
            // the call and subsequent walk, and size points to a writable u32.
            // Reserved is null as required; no pointers escape the buffer's life.
            unsafe {
                GetAdaptersAddresses(
                    AF_INET6,
                    flags,
                    ptr::null(),
                    buffer.words.as_mut_ptr().cast(),
                    size,
                )
            }
        })
    }

    fn probe_with(
        mut enumerate: impl FnMut(&mut AdapterBuffer, &mut u32) -> u32,
    ) -> Ipv6Capabilities {
        // Microsoft recommends starting at 15 KiB to avoid the common retry.
        let mut bytes = 15 * 1024;
        for _ in 0..MAX_ATTEMPTS {
            if bytes > MAX_BUFFER_BYTES {
                break;
            }
            let mut buffer = AdapterBuffer::new(bytes);
            // Bounded above to 1 MiB, which fits in the API's ULONG size.
            let mut size = buffer.byte_len() as u32;
            match enumerate(&mut buffer, &mut size) {
                0 => return buffer.capabilities(),
                ERROR_BUFFER_OVERFLOW if size as usize > buffer.byte_len() => {
                    bytes = size as usize;
                }
                _ => break, // Includes ERROR_NO_DATA, unsupported IPv6, and failures.
            }
        }
        Ipv6Capabilities::default()
    }

    #[cfg(test)]
    mod tests {
        use std::mem::{align_of, offset_of};

        use super::*;

        // Populate native records byte-by-byte without unsafe test code. The Vec
        // never resizes after pointer values are installed, just like the OS API.
        fn put<const N: usize>(buffer: &mut AdapterBuffer, offset: usize, bytes: [u8; N]) {
            assert!(offset + N <= buffer.byte_len());
            for (index, byte) in bytes.into_iter().enumerate() {
                let position = offset + index;
                let mut word = buffer.words[position / 8].to_ne_bytes();
                word[position % 8] = byte;
                buffer.words[position / 8] = u64::from_ne_bytes(word);
            }
        }

        fn unicast_offset() -> usize {
            size_of::<AdapterAddresses>()
        }

        fn socket_offset() -> usize {
            unicast_offset() + size_of::<UnicastAddress>()
        }

        fn fixture() -> AdapterBuffer {
            let mut buffer = AdapterBuffer::new(socket_offset() + size_of::<SockaddrIn6>());
            let start = buffer.words.as_ptr() as usize;
            put(
                &mut buffer,
                offset_of!(AdapterAddresses, length),
                (size_of::<AdapterAddresses>() as u32).to_ne_bytes(),
            );
            put(
                &mut buffer,
                offset_of!(AdapterAddresses, first_unicast),
                (start + unicast_offset()).to_ne_bytes(),
            );
            put(
                &mut buffer,
                offset_of!(AdapterAddresses, if_type),
                6_u32.to_ne_bytes(),
            );
            put(
                &mut buffer,
                offset_of!(AdapterAddresses, oper_status),
                IF_OPER_STATUS_UP.to_ne_bytes(),
            );
            put(
                &mut buffer,
                unicast_offset() + offset_of!(UnicastAddress, length),
                (size_of::<UnicastAddress>() as u32).to_ne_bytes(),
            );
            put(
                &mut buffer,
                unicast_offset() + offset_of!(UnicastAddress, dad_state),
                IP_DAD_STATE_PREFERRED.to_ne_bytes(),
            );
            put(
                &mut buffer,
                unicast_offset()
                    + offset_of!(UnicastAddress, address)
                    + offset_of!(SocketAddress, sockaddr),
                (start + socket_offset()).to_ne_bytes(),
            );
            put(
                &mut buffer,
                unicast_offset()
                    + offset_of!(UnicastAddress, address)
                    + offset_of!(SocketAddress, length),
                (size_of::<SockaddrIn6>() as i32).to_ne_bytes(),
            );
            put(
                &mut buffer,
                socket_offset() + offset_of!(SockaddrIn6, family),
                (AF_INET6 as u16).to_ne_bytes(),
            );
            put(
                &mut buffer,
                socket_offset() + offset_of!(SockaddrIn6, addr),
                "240e::1234".parse::<Ipv6Addr>().unwrap().octets(),
            );
            buffer
        }

        #[test]
        fn native_record_prefixes_match_windows_sdk_offsets() {
            let pointer_size = size_of::<usize>();
            assert_eq!(align_of::<AdapterAddresses>(), 8);
            assert_eq!(align_of::<UnicastAddress>(), 8);
            assert!(align_of::<u64>() >= 8);
            assert_eq!(offset_of!(AdapterAddresses, next), 8);
            assert_eq!(
                offset_of!(AdapterAddresses, first_unicast),
                8 + 2 * pointer_size
            );
            assert_eq!(
                offset_of!(AdapterAddresses, oper_status),
                32 + 9 * pointer_size
            );
            assert_eq!(offset_of!(UnicastAddress, dad_state), 16 + 3 * pointer_size);
            assert_eq!(offset_of!(SockaddrIn6, addr), 8);
            assert_eq!(size_of::<SockaddrIn6>(), 28);
        }

        #[test]
        fn native_walk_only_accepts_up_nonloopback_preferred_addresses() {
            assert_eq!(fixture().capabilities().global_ipv6_addrs, ["240e::1234"]);
            for (offset, value) in [
                (
                    offset_of!(AdapterAddresses, if_type),
                    IF_TYPE_SOFTWARE_LOOPBACK,
                ),
                (offset_of!(AdapterAddresses, oper_status), 2),
                (offset_of!(AdapterAddresses, oper_status), 7),
                (unicast_offset() + offset_of!(UnicastAddress, dad_state), 0),
                (unicast_offset() + offset_of!(UnicastAddress, dad_state), 1),
                (unicast_offset() + offset_of!(UnicastAddress, dad_state), 2),
                (unicast_offset() + offset_of!(UnicastAddress, dad_state), 3),
            ] {
                let mut buffer = fixture();
                put(&mut buffer, offset, value.to_ne_bytes());
                assert_eq!(buffer.capabilities(), Ipv6Capabilities::default());
            }
            let mut buffer = fixture();
            put(
                &mut buffer,
                socket_offset() + offset_of!(SockaddrIn6, addr),
                "2001:db8::1".parse::<Ipv6Addr>().unwrap().octets(),
            );
            assert_eq!(buffer.capabilities(), Ipv6Capabilities::default());
        }

        #[test]
        fn native_walk_rejects_short_records_and_out_of_buffer_pointers() {
            for (offset, value) in [
                (
                    offset_of!(AdapterAddresses, length),
                    size_of::<AdapterAddresses>() as u32 - 1,
                ),
                (
                    unicast_offset() + offset_of!(UnicastAddress, length),
                    size_of::<UnicastAddress>() as u32 - 1,
                ),
                (
                    unicast_offset()
                        + offset_of!(UnicastAddress, address)
                        + offset_of!(SocketAddress, length),
                    size_of::<SockaddrIn6>() as u32 - 1,
                ),
            ] {
                let mut buffer = fixture();
                put(&mut buffer, offset, value.to_ne_bytes());
                assert_eq!(buffer.capabilities(), Ipv6Capabilities::default());
            }
            for offset in [
                offset_of!(AdapterAddresses, first_unicast),
                unicast_offset()
                    + offset_of!(UnicastAddress, address)
                    + offset_of!(SocketAddress, sockaddr),
            ] {
                let mut buffer = fixture();
                let outside = buffer.words.as_ptr() as usize + buffer.byte_len();
                put(&mut buffer, offset, outside.to_ne_bytes());
                assert_eq!(buffer.capabilities(), Ipv6Capabilities::default());
            }
            let mut buffer = fixture();
            put(
                &mut buffer,
                socket_offset() + offset_of!(SockaddrIn6, family),
                2_u16.to_ne_bytes(),
            );
            assert_eq!(buffer.capabilities(), Ipv6Capabilities::default());
            assert_eq!(
                AdapterBuffer::new(8).capabilities(),
                Ipv6Capabilities::default()
            );
        }

        #[test]
        fn native_walk_is_bounded_even_with_cyclic_lists() {
            let mut buffer = fixture();
            let start = buffer.words.as_ptr() as usize;
            put(
                &mut buffer,
                offset_of!(AdapterAddresses, next),
                start.to_ne_bytes(),
            );
            put(
                &mut buffer,
                unicast_offset() + offset_of!(UnicastAddress, next),
                (start + unicast_offset()).to_ne_bytes(),
            );
            assert_eq!(buffer.capabilities().global_ipv6_addrs, ["240e::1234"]);
        }

        #[test]
        fn native_probe_retries_overflow_but_bounds_attempts_and_allocation() {
            let mut calls = 0;
            let result = probe_with(|buffer, size| {
                calls += 1;
                if calls == 1 {
                    *size = 32 * 1024;
                    ERROR_BUFFER_OVERFLOW
                } else {
                    *buffer = fixture();
                    0
                }
            });
            assert_eq!(calls, 2);
            assert!(result.has_public_ipv6);

            calls = 0;
            assert_eq!(
                probe_with(|_, size| {
                    calls += 1;
                    *size *= 2;
                    ERROR_BUFFER_OVERFLOW
                }),
                Ipv6Capabilities::default()
            );
            assert_eq!(calls, MAX_ATTEMPTS);

            for requested in [0, MAX_BUFFER_BYTES as u32 + 1] {
                calls = 0;
                assert_eq!(
                    probe_with(|_, size| {
                        calls += 1;
                        *size = requested;
                        ERROR_BUFFER_OVERFLOW
                    }),
                    Ipv6Capabilities::default()
                );
                assert_eq!(calls, 1);
            }
            assert_eq!(probe_with(|_, _| 232), Ipv6Capabilities::default());
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn strings(values: &[&str]) -> Vec<String> {
        values.iter().map(|value| (*value).to_owned()).collect()
    }

    fn addr(value: &str) -> Ipv6Addr {
        value.parse().unwrap()
    }

    #[test]
    fn global_unicast_classification_and_prefix_boundaries() {
        for literal in [
            "2000::",
            "2000:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:1::",
            "2001:2:1::",
            "2001:3::",
            "2001:f:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:30::",
            "2001:db7:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:db9::",
            "2001:4860:4860::8888",
            "2003::",
            "240e:1234:5678::abcd",
            "2606:4700:4700::1111",
            "2fff:ffff::1",
            "3fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        ] {
            assert!(is_global_unicast_ipv6(addr(literal)), "{literal}");
        }
        for literal in [
            "::",
            "::1",
            "::192.0.2.1",
            "::ffff:192.0.2.1",
            "64:ff9b::192.0.2.1",
            "100::1",
            "1fff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001::",
            "2001:0:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:2::",
            "2001:2:0:ffff:ffff:ffff:ffff:ffff",
            "2001:10::",
            "2001:1f:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:20::",
            "2001:2f:ffff:ffff:ffff:ffff:ffff:ffff",
            "2001:db8::",
            "2001:db8:ffff:ffff:ffff:ffff:ffff:ffff",
            "2002::",
            "2002:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
            "4000::",
            "fc00::1",
            "fdff:ffff::1",
            "fe80::1",
            "febf:ffff::1",
            "fec0::1",
            "ff00::",
            "ff02::1",
            "ffff:ffff:ffff:ffff:ffff:ffff:ffff:ffff",
        ] {
            assert!(!is_global_unicast_ipv6(addr(literal)), "{literal}");
        }
    }

    #[test]
    fn capabilities_are_canonical_sorted_unique_filtered_and_capped() {
        let mut addresses: Vec<_> = (1..=20)
            .rev()
            .map(|suffix| Ipv6Addr::new(0x240e, 0, 0, 0, 0, 0, 0, suffix))
            .collect();
        addresses.extend([addr("240e::1"), Ipv6Addr::LOCALHOST, addr("2001:db8::1")]);
        let capabilities = Ipv6Capabilities::from_addrs(addresses);
        assert!(capabilities.has_public_ipv6);
        assert!(capabilities.can_assist_peers);
        assert_eq!(
            capabilities.global_ipv6_addrs,
            strings(&[
                "240e::1", "240e::10", "240e::11", "240e::12", "240e::13", "240e::14", "240e::2",
                "240e::3",
            ])
        );
        assert_eq!(
            serde_json::from_str::<Ipv6Capabilities>(
                &serde_json::to_string(&capabilities).unwrap()
            )
            .unwrap(),
            capabilities
        );
        assert_eq!(
            Ipv6Capabilities::from_addrs([Ipv6Addr::LOCALHOST]),
            Ipv6Capabilities::default()
        );
        assert_eq!(
            Ipv6Capabilities::from_addrs([]),
            Ipv6Capabilities::default()
        );
    }

    #[test]
    fn fresh_active_network_snapshot_wins_and_expiry_restores_native_probe() {
        let now = Instant::now();
        let native = Ipv6Capabilities::from_addrs([addr("240e::1")]);
        let fallback = (now, Ipv6Capabilities::from_addrs([addr("240e::2")]));
        assert_eq!(
            with_platform_ipv6_snapshot(native.clone(), Some(&fallback), now),
            fallback.1
        );
        assert_eq!(
            with_platform_ipv6_snapshot(Ipv6Capabilities::default(), Some(&fallback), now),
            fallback.1
        );
        assert_eq!(
            with_platform_ipv6_snapshot(
                native.clone(),
                Some(&fallback),
                now + PLATFORM_IPV6_MAX_AGE + Duration::from_secs(1)
            ),
            native
        );
        assert_eq!(
            with_platform_ipv6_snapshot(Ipv6Capabilities::default(), None, now),
            Ipv6Capabilities::default()
        );
    }

    #[test]
    fn platform_updates_filter_addresses_record_offline_and_allow_invalidation() {
        let filtered = set_platform_ipv6_addresses(vec![
            addr("240e::1"),
            addr("240e::1"),
            addr("fd00::1"),
            addr("fe80::1"),
            addr("2001:db8::1"),
        ]);
        assert_eq!(filtered.global_ipv6_addrs, strings(&["240e::1"]));
        assert_eq!(
            set_platform_ipv6_addresses(Vec::new()),
            Ipv6Capabilities::default()
        );
        {
            let snapshot = PLATFORM_IPV6.get().unwrap().read().unwrap();
            assert!(snapshot.is_some());
            assert_eq!(
                with_platform_ipv6_snapshot(
                    Ipv6Capabilities::from_addrs([addr("240e::2")]),
                    snapshot.as_ref(),
                    Instant::now()
                ),
                Ipv6Capabilities::default(),
                "fresh offline state must hide stale native IMS addresses"
            );
        }
        clear_platform_ipv6_addresses();
        assert!(PLATFORM_IPV6.get().unwrap().read().unwrap().is_none());
    }

    #[test]
    fn assist_url_validation_canonicalizes_supported_endpoints() {
        for (input, expected) in [
            ("udp://[240e::1]:1", "udp://[240e::1]:1"),
            (
                "tcp://[2606:4700::1111]:65535",
                "tcp://[2606:4700::1111]:65535",
            ),
            (
                "UDP://[240E:0001:0000:0000:0000:0000:0000:ABCD]:00123",
                "udp://[240e:1::abcd]:123",
            ),
            (
                "TcP://[2001:4860::8888]:54321",
                "tcp://[2001:4860::8888]:54321",
            ),
        ] {
            assert_eq!(validate_ipv6_assist_url(input).unwrap(), expected);
        }
    }

    #[test]
    fn assist_url_validation_rejects_special_addresses_and_other_hosts() {
        for host in [
            "::",
            "::1",
            "fe80::1",
            "fc00::1",
            "fd12::1",
            "ff02::1",
            "::ffff:192.0.2.1",
            "2001:db8::1",
            "2001::1",
            "2001:2::1",
            "2001:10::1",
            "2001:20::1",
            "2002::1",
            "4000::1",
            "127.0.0.1",
            "192.168.1.1",
            "example.com",
            "240e::1%12",
            "240e::1%25eth0",
        ] {
            for scheme in ["tcp", "udp"] {
                let url = format!("{scheme}://[{host}]:1234");
                assert!(validate_ipv6_assist_url(&url).is_err(), "{url}");
            }
        }
    }

    #[test]
    fn assist_url_validation_rejects_malformed_or_decorated_urls() {
        for url in [
            "",
            "not a URL",
            "udp://[240e::1]",
            "udp://[240e::1]:",
            "udp://[240e::1]:0",
            "udp://[240e::1]:00000",
            "udp://[240e::1]:65536",
            "udp://[240e::1]:-1",
            "udp://[240e::1]:+1",
            "udp://[240e::1]:1.0",
            "udp://[240e::1]:000001",
            "udp://[240e::1]:1 ",
            " udp://[240e::1]:1",
            "udp://[240e::1]:1\n",
            "udp://[240e::1]:1/",
            "udp://[240e::1]:1/path",
            "udp://[240e::1]:1?foo=bar",
            "udp://[240e::1]:1#fragment",
            "udp://user@[240e::1]:1",
            "udp://[240e::1]:1:2",
            "udp://240e::1:1234",
            "udp://127.0.0.1:1234",
            "udp://example.com:1234",
            "http://[240e::1]:1234",
            "https://[240e::1]:1234",
            "quic://[240e::1]:1234",
            "wg://[240e::1]:1234",
            "ws://[240e::1]:1234",
            "udp:[240e::1]:1234",
        ] {
            assert!(validate_ipv6_assist_url(url).is_err(), "{url:?}");
        }
        assert!(
            validate_ipv6_assist_url(&format!("udp://[240e::1]:{}", "1".repeat(4096))).is_err()
        );
    }

    #[test]
    fn synthesis_expands_ipv6_wildcards_and_retains_concrete_listeners() {
        let listeners = strings(&[
            "udp://[::]:54321",
            "tcp://0.0.0.0:54321",
            "tcp://[::]:12345",
            "udp://[240E:0000:0:0:0:0:0:1]:54321",
            "tcp://[2606:4700::1111]:9876",
            "udp://[::]:54321",
        ]);
        let addresses = [
            addr("240e::1"),
            addr("240e::2"),
            addr("240e::1"),
            addr("fd00::1"),
        ];
        assert_eq!(
            synthesize_ipv6_assist_urls(&listeners, &addresses),
            strings(&[
                "udp://[240e::1]:54321",
                "tcp://[240e::1]:12345",
                "tcp://[2606:4700::1111]:9876",
                "udp://[240e::2]:54321",
                "tcp://[240e::2]:12345",
            ])
        );
        assert_eq!(
            synthesize_ipv6_assist_urls(&listeners, &[]),
            strings(&["udp://[240e::1]:54321", "tcp://[2606:4700::1111]:9876"])
        );
    }

    #[test]
    fn synthesis_rejects_nonlisteners_and_is_bounded() {
        let listeners = strings(&[
            "udp://[::]:0",
            "tcp://[::1]:1234",
            "udp://[fe80::1]:1234",
            "udp://[2001:db8::1]:1234",
            "udp://0.0.0.0:1234",
            "quic://[::]:1234",
            "udp://[::]:1234/path",
            "invalid",
            "tcp://[::]:65536",
        ]);
        assert!(synthesize_ipv6_assist_urls(&listeners, &[addr("240e::1")]).is_empty());
        let addresses: Vec<_> = (1..=20)
            .map(|suffix| Ipv6Addr::new(0x240e, 0, 0, 0, 0, 0, 0, suffix))
            .collect();
        let urls = synthesize_ipv6_assist_urls(&strings(&["udp://[::]:1234"]), &addresses);
        assert_eq!(urls.len(), MAX_ASSIST_URLS);
        assert_eq!(urls.first().unwrap(), "udp://[240e::1]:1234");
        assert_eq!(urls.last().unwrap(), "udp://[240e::8]:1234");
        assert!(urls.iter().all(|url| validate_ipv6_assist_url(url).is_ok()));
        let concrete: Vec<_> = addresses
            .iter()
            .map(|addr| format!("tcp://[{addr}]:54321"))
            .collect();
        assert_eq!(
            synthesize_ipv6_assist_urls(&concrete, &[]).len(),
            MAX_ASSIST_URLS
        );
    }

    #[test]
    fn synthesis_preserves_tcp_and_udp_when_address_budget_is_full() {
        let addresses: Vec<_> = (1..=8)
            .map(|suffix| Ipv6Addr::new(0x240e, 0, 0, 0, 0, 0, 0, suffix))
            .collect();
        let urls = synthesize_ipv6_assist_urls(
            &strings(&["tcp://[::]:10001", "udp://[::]:10002"]),
            &addresses,
        );
        assert_eq!(urls.len(), MAX_ASSIST_URLS);
        for suffix in 1..=4 {
            assert!(urls.contains(&format!("tcp://[240e::{suffix}]:10001")));
            assert!(urls.contains(&format!("udp://[240e::{suffix}]:10002")));
        }
    }

    #[test]
    fn bootstrap_merge_preserves_order_and_deduplicates_case_insensitively() {
        let base = strings(&[
            " udp://192.0.2.1:1234 ",
            "TCP://relay.example:2345",
            "tcp://RELAY.EXAMPLE:2345",
            "udp://[240E::1]:3456",
            "wss://signal.example:443/overlay",
            "",
            " \t ",
        ]);
        let assists = strings(&[
            "UDP://[240e::1]:3456",
            "tcp://[240e::2]:4567",
            "TCP://[240E::2]:4567",
            "udp://[240e::3]:5678",
            "udp://[::1]:1234",
            "quic://[240e::4]:6789",
            "invalid",
        ]);
        assert_eq!(
            merge_bootstrap_peers_with_ipv6_assist(&base, &assists),
            strings(&[
                "udp://192.0.2.1:1234",
                "TCP://relay.example:2345",
                "udp://[240E::1]:3456",
                "wss://signal.example:443/overlay",
                "tcp://[240e::2]:4567",
                "udp://[240e::3]:5678",
            ])
        );
        assert!(merge_bootstrap_peers_with_ipv6_assist(&[], &[]).is_empty());
    }

    #[test]
    fn bootstrap_merge_caps_total_entries_and_discards_oversized_inputs() {
        let base: Vec<_> = (1..=40)
            .map(|port| format!("udp://192.0.2.1:{port}"))
            .collect();
        let assists: Vec<_> = (1..=40)
            .map(|port| format!("tcp://[240e::1]:{port}"))
            .collect();
        assert_eq!(
            merge_bootstrap_peers_with_ipv6_assist(&base, &assists),
            base[..MAX_BOOTSTRAP_PEERS]
        );
        let merged = merge_bootstrap_peers_with_ipv6_assist(&base[..20], &assists);
        assert_eq!(merged.len(), MAX_BOOTSTRAP_PEERS);
        assert_eq!(&merged[..20], &base[..20]);
        assert_eq!(&merged[20..], &assists[..4]);
        assert_eq!(
            merge_bootstrap_peers_with_ipv6_assist(&[], &assists).len(),
            MAX_BOOTSTRAP_PEERS
        );
        assert!(merge_bootstrap_peers_with_ipv6_assist(
            &[
                "x".repeat(MAX_BOOTSTRAP_URL_LEN + 1),
                "udp://bad\0host:1".into()
            ],
            &["x".repeat(4096), "udp://[240e::1]:0".into()],
        )
        .is_empty());
    }

    #[test]
    fn proc_parser_selects_preferred_global_addresses_without_loopback() {
        let contents = "\
            00000000000000000000000000000001 01 80 10 80 lo\n\
            240e0000000000000000000000000002 02 40 00 80 eth0\n\
            240e0000000000000000000000000001 02 40 00 01 eth0\n\
            240e0000000000000000000000000002 03 40 00 80 wlan0\n\
            240e0000000000000000000000000003 01 40 00 80 lo\n\
            fe800000000000000000000000000001 02 40 20 80 eth0\n\
            fd000000000000000000000000000001 02 40 00 80 eth0\n\
            20010db8000000000000000000000001 02 40 00 80 eth0\n\
            240e0000000000000000000000000004 02 40 00 20 eth0\n\
            240e0000000000000000000000000005 02 40 00 40 eth0\n\
            240e0000000000000000000000000006 02 40 00 08 eth0\n\
            240e0000000000000000000000000007 02 40 00 04 eth0\n\
            240e0000000000000000000000000008 02 40 20 80 eth0\n";
        assert_eq!(
            parse_proc_net_if_inet6(contents),
            Ipv6Capabilities {
                has_public_ipv6: true,
                global_ipv6_addrs: strings(&["240e::1", "240e::2"]),
                can_assist_peers: true,
            }
        );
    }

    #[test]
    fn proc_parser_ignores_empty_malformed_and_truncated_records() {
        for contents in [
            "",
            "\n\t",
            "garbage",
            "240e0000000000000000000000000001 02 40 00 80",
            "240e0000000000000000000000000001 02 40 00 80 eth0 extra",
            "240e0000000000000000000000000001 xx 40 00 80 eth0",
            "240e0000000000000000000000000001 00 40 00 80 eth0",
            "240e0000000000000000000000000001 02 81 00 80 eth0",
            "240e0000000000000000000000000001 02 xx 00 80 eth0",
            "240e0000000000000000000000000001 02 40 xx 80 eth0",
            "240e0000000000000000000000000001 02 40 00 xx eth0",
            "240e::1 02 40 00 80 eth0",
            "240g0000000000000000000000000001 02 40 00 80 eth0",
            "240e000000000000000000000000000 02 40 00 80 eth0",
        ] {
            assert_eq!(
                parse_proc_net_if_inet6(contents),
                Ipv6Capabilities::default(),
                "{contents}"
            );
        }
    }

    #[test]
    fn local_probe_is_headless_safe_and_respects_capability_invariants() {
        // Enumeration only: no socket binds, DNS, internet access, or requirement
        // for an IPv6-capable adapter on the machine running these tests.
        let capabilities = probe_local_ipv6();
        assert!(capabilities.global_ipv6_addrs.len() <= MAX_GLOBAL_ADDRS);
        assert_eq!(
            capabilities.has_public_ipv6,
            !capabilities.global_ipv6_addrs.is_empty()
        );
        assert_eq!(capabilities.can_assist_peers, capabilities.has_public_ipv6);
        assert!(capabilities
            .global_ipv6_addrs
            .windows(2)
            .all(|pair| pair[0] < pair[1]));
        for literal in capabilities.global_ipv6_addrs {
            let ip = addr(&literal);
            assert!(is_global_unicast_ipv6(ip));
            assert_eq!(literal, ip.to_string());
        }
    }
}
