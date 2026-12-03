//! PHP's `$request->ip()` as text, spelled as the client or proxy wrote it.
//!
//! Laravel Rust's `Request::ip()` is a parsed address, so `2001:DB8::1` and `2001:db8:0:0:0:0:0:1`
//! come out the same, and an IPv4-mapped address comes out as IPv4. Symfony's `getClientIp()` keeps
//! the `X-Forwarded-For` entry's text. Where the text matters, such as the demo's email hash, use
//! [`php_client_ip`].

use std::net::{IpAddr, SocketAddr};

use axum::extract::ConnectInfo;
use laravel::http::Request;

use crate::config::koel::Koel;

/// `getClientIp()` under koel's `TrustProxies` (only `X-Forwarded-For` is trusted, not
/// `Forwarded`): the right-most forwarded address that isn't a trusted proxy, else the first
/// trusted one, else the calling address (`REMOTE_ADDR`).
#[must_use]
pub fn php_client_ip(request: &Request) -> String {
    let peer = request
        .extension::<ConnectInfo<SocketAddr>>()
        .map_or(IpAddr::from([0, 0, 0, 0]), |info| info.0.ip().to_canonical());
    let remote_addr = peer.to_string();

    let setting = super::middleware::trusted_proxies(&laravel::config().section::<Koel>().trusted_proxies);
    let proxies: Vec<Network> = if setting.iter().any(|proxy| proxy == "*") {
        // `setTrustedProxyIpAddressesToTheCallingIp()` trusts every address.
        vec![
            Network(IpAddr::from([0, 0, 0, 0]), 0),
            Network(IpAddr::from([0u16; 8]), 0),
        ]
    } else {
        setting.iter().filter_map(|proxy| Network::parse(proxy)).collect()
    };
    let trusted = |address: IpAddr| proxies.iter().any(|network| network.contains(address));

    if !trusted(peer) {
        return remote_addr;
    }

    // `$request->headers->get()`: PHP's server hands repeated headers over joined with ", ".
    let header: Vec<String> = request
        .headers()
        .get_all("x-forwarded-for")
        .iter()
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .collect();
    if header.is_empty() {
        return remote_addr;
    }
    let header = header.join(", ");

    // `normalizeAndFilterClientIps()`, with the calling address completing the chain.
    let mut chain: Vec<String> = Vec::new();
    let mut first_trusted = None;
    for entry in header.split(',').map(php_trim).chain([remote_addr.as_str()]) {
        let entry = strip_port(entry);
        let Ok(address) = entry.parse::<IpAddr>() else {
            continue;
        };
        if trusted(address) {
            first_trusted.get_or_insert_with(|| entry.to_owned());
        } else {
            chain.push(entry.to_owned());
        }
    }

    chain.pop().or(first_trusted).unwrap_or(remote_addr)
}

/// PHP's `trim()`.
fn php_trim(text: &str) -> &str {
    text.trim_matches([' ', '\t', '\n', '\r', '\0', '\x0B'])
}

/// The brackets and port of `[v6]:port`, and the port of `v4:port`, as Symfony strips them.
fn strip_port(entry: &str) -> &str {
    if let Some(rest) = entry.strip_prefix('[') {
        // Without a closing bracket, PHP's `substr($ip, 1, false - 1)` drops the last character.
        return match rest.find(']') {
            Some(end) => &rest[..end],
            None => rest.get(..rest.len().saturating_sub(1)).unwrap_or_default(),
        };
    }
    // `strpos($ip, '.')` is truthy only past the first character.
    if entry.find('.').is_some_and(|dot| dot > 0) && entry.matches(':').count() == 1 {
        return entry.split(':').next().unwrap_or_default();
    }

    entry
}

/// A trusted proxy's address and prefix length, matched as `IpUtils::checkIp()` matches: within the
/// same family, and an IPv4-mapped IPv6 address also as its IPv4 host.
struct Network(IpAddr, u8);

impl Network {
    fn parse(proxy: &str) -> Option<Self> {
        let (address, prefix) = proxy.split_once('/').map_or((proxy, None), |(a, p)| (a, Some(p)));
        let address: IpAddr = address.parse().ok()?;
        let longest = if address.is_ipv4() { 32 } else { 128 };
        let prefix = prefix.map_or(Some(longest), |prefix| prefix.parse().ok())?;

        (prefix <= longest).then_some(Self(address, prefix))
    }

    fn contains(&self, address: IpAddr) -> bool {
        match (self.0, address) {
            (IpAddr::V4(network), IpAddr::V4(address)) => prefix_matches(network.to_bits(), address.to_bits(), self.1),
            (IpAddr::V6(network), IpAddr::V6(address)) => prefix_matches(network.to_bits(), address.to_bits(), self.1),
            (IpAddr::V4(network), IpAddr::V6(address)) => address
                .to_ipv4_mapped()
                .is_some_and(|host| prefix_matches(network.to_bits(), host.to_bits(), self.1)),
            (IpAddr::V6(_), IpAddr::V4(_)) => false,
        }
    }
}

fn prefix_matches<T>(network: T, address: T, prefix: u8) -> bool
where
    T: Copy + std::ops::BitXor<Output = T> + std::ops::Shr<u32, Output = T> + PartialEq + From<u8>,
{
    let bits = u32::try_from(size_of::<T>() * 8).unwrap_or(128);
    let prefix = u32::from(prefix);
    prefix == 0 || ((network ^ address) >> (bits - prefix)) == T::from(0)
}
