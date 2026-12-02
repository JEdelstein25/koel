//! Port of `App\Services\Network\Network`: decides whether a URL or host is safe to reach, meaning
//! HTTP(S) and resolving only to public addresses.

use std::future::Future;
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};
use std::pin::Pin;
use std::sync::Arc;

use laravel::container::singleton;
use laravel::http::client::reqwest::Url;

/// A DNS lookup in progress.
pub type Lookup<'a> = Pin<Box<dyn Future<Output = io::Result<Vec<IpAddr>>> + Send + 'a>>;

/// How [`Network`] looks up a host and which addresses it treats as public.
///
/// The system resolver is the default. Tests swap in their own, the way the PHP tests mock
/// `Network`, to answer lookups without DNS or to let a loopback fixture server through.
pub trait Resolver: Send + Sync {
    /// Every A and AAAA answer for `host`. An error means the lookup failed.
    fn lookup<'a>(&'a self, host: &'a str) -> Lookup<'a>;

    /// Whether `ip` may be dialed.
    fn is_public(&self, ip: IpAddr) -> bool {
        is_public_ip(ip)
    }
}

/// Looks hosts up with the operating system's resolver.
pub struct SystemResolver;

impl Resolver for SystemResolver {
    fn lookup<'a>(&'a self, host: &'a str) -> Lookup<'a> {
        Box::pin(async move {
            Ok(tokio::net::lookup_host((host, 0))
                .await?
                .map(|address| address.ip())
                .collect())
        })
    }
}

#[derive(Clone)]
pub struct Network {
    resolver: Arc<dyn Resolver>,
}

#[singleton]
async fn network() -> laravel::Result<Network> {
    Ok(Network::new())
}

impl Default for Network {
    fn default() -> Self {
        Self::new()
    }
}

impl Network {
    /// A network that resolves hosts with the system resolver.
    pub fn new() -> Self {
        Self::with_resolver(SystemResolver)
    }

    pub fn with_resolver(resolver: impl Resolver + 'static) -> Self {
        Self {
            resolver: Arc::new(resolver),
        }
    }

    /// Whether the URL is HTTP(S) and its host resolves only to public addresses. Redirects
    /// aren't followed; the `SafeUrl` rule checks those.
    pub async fn is_safe_url(&self, url: &str) -> bool {
        !self.resolve_url_to_public_ips(url).await.is_empty()
    }

    /// The public addresses the URL's host may be dialed at, or none when the scheme isn't
    /// HTTP(S) or the host resolves to anything that isn't public.
    ///
    /// Code that connects on its own should dial one of these addresses rather than the host, so
    /// the connection lands on the answer that was checked rather than on a second lookup.
    pub async fn resolve_url_to_public_ips(&self, url: &str) -> Vec<IpAddr> {
        match checked_host(url) {
            Some(host) => self.resolve_to_public_ips(&host).await,
            None => Vec::new(),
        }
    }

    /// Whether the host resolves only to public addresses.
    pub async fn is_public_host(&self, host: &str) -> bool {
        !self.resolve_to_public_ips(host).await.is_empty()
    }

    /// The host's addresses, or none when it can't be resolved, has no records, or has *any*
    /// address that isn't public. A mixed public and private answer rejects the whole host, so
    /// code that does its own lookup later can't land on the private record.
    ///
    /// An IPv4 literal must be written in canonical dotted-quad form. Parsers disagree on forms
    /// such as `0177.0.0.1` (decimal 177 to some, octal 127 to glibc), so those are refused, as is
    /// any other host that ends in a number.
    pub async fn resolve_to_public_ips(&self, host: &str) -> Vec<IpAddr> {
        let host = unwrap_ipv6_literal(host);

        if let Ok(ip) = host.parse::<IpAddr>() {
            return if self.resolver.is_public(ip) {
                vec![ip]
            } else {
                Vec::new()
            };
        }

        if host.is_empty() || ends_in_number(host) {
            return Vec::new();
        }

        match self.resolver.lookup(host).await {
            Ok(ips) if ips.iter().all(|&ip| self.resolver.is_public(ip)) => ips,
            _ => Vec::new(),
        }
    }
}

/// The URL's host as the HTTP client will dial it, when the URL is HTTP(S) and has a host.
///
/// The URL parser fills in what PHP's URI parser leaves alone: it reads `http:///path` as host
/// `path` and normalizes `1.2.3.04` to `1.2.3.4`. Both are refused here, as PHP refuses them, by
/// comparing with the host as written.
pub(crate) fn checked_host(url: &str) -> Option<String> {
    let parsed = Url::parse(url).ok()?;

    if !matches!(parsed.scheme(), "http" | "https") {
        return None;
    }

    let written = written_host(url)?;
    let host = parsed.host_str()?;

    if host.parse::<Ipv4Addr>().is_ok() && written != host {
        return None;
    }

    Some(host.to_owned())
}

/// The host part of `scheme://user@host:port/...` exactly as written, or `None` when empty.
fn written_host(url: &str) -> Option<&str> {
    let (_, rest) = url.split_once("://")?;
    let authority = rest.split(['/', '?', '#', '\\']).next().unwrap_or_default();
    let host_and_port = authority.rsplit_once('@').map_or(authority, |(_, host)| host);
    let host = match host_and_port.find(']') {
        Some(end) if host_and_port.starts_with('[') => &host_and_port[..=end],
        _ => host_and_port.split(':').next().unwrap_or_default(),
    };

    (!host.is_empty()).then_some(host)
}

/// A URI parser keeps the brackets around an IPv6 literal host, as in `[::1]`, which no IP parser
/// accepts. Brackets come off only when they wrap an IPv6 literal; a bracketed IPv4 address stays
/// bracketed and so unparseable, which fails closed.
pub fn unwrap_ipv6_literal(host: &str) -> &str {
    match host.strip_prefix('[').and_then(|inner| inner.strip_suffix(']')) {
        Some(inner) if inner.parse::<Ipv6Addr>().is_ok() => inner,
        _ => host,
    }
}

/// Whether a host's last label is a number, so that URL parsers and resolvers read the host as
/// an IPv4 address in some form (WHATWG URL "ends in a number").
fn ends_in_number(host: &str) -> bool {
    let host = host.strip_suffix('.').unwrap_or(host);
    let last = host.rsplit('.').next().unwrap_or_default();
    let hex = last.strip_prefix("0x").or_else(|| last.strip_prefix("0X"));

    (!last.is_empty() && last.bytes().all(|byte| byte.is_ascii_digit()))
        || hex.is_some_and(|digits| digits.bytes().all(|byte| byte.is_ascii_hexdigit()))
}

/// Whether the address is public, as ip-lib's `RangeType::T_PUBLIC` decides, which the PHP app
/// uses.
///
/// IPv4 is public outside the special-purpose ranges below. IPv6 is public only in `2000::/3`,
/// and 6to4 (`2002::/16`) and IPv4-mapped (`::ffff:0:0/96`) addresses are judged by the IPv4
/// address they carry. So NAT64 (`64:ff9b::/96`) is reserved, and private, loopback, link-local,
/// and multicast IPv6 ranges all fall outside `2000::/3`.
pub fn is_public_ip(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(ip) => is_public_ipv4(ip),
        IpAddr::V6(ip) => match embedded_ipv4(ip) {
            Some(ipv4) => is_public_ipv4(ipv4),
            None => ip.segments()[0] & 0xe000 == 0x2000,
        },
    }
}

fn is_public_ipv4(ip: Ipv4Addr) -> bool {
    const RESERVED: [(u32, u32); 15] = [
        (0x0000_0000, 8),  // 0.0.0.0/8, this network
        (0x0a00_0000, 8),  // 10.0.0.0/8, private
        (0x6440_0000, 10), // 100.64.0.0/10, carrier-grade NAT
        (0x7f00_0000, 8),  // 127.0.0.0/8, loopback
        (0xa9fe_0000, 16), // 169.254.0.0/16, link-local
        (0xac10_0000, 12), // 172.16.0.0/12, private
        (0xc000_0000, 24), // 192.0.0.0/24, reserved
        (0xc000_0200, 24), // 192.0.2.0/24, documentation
        (0xc058_6300, 24), // 192.88.99.0/24, 6to4 anycast relay
        (0xc0a8_0000, 16), // 192.168.0.0/16, private
        (0xc612_0000, 15), // 198.18.0.0/15, benchmarking
        (0xc633_6400, 24), // 198.51.100.0/24, documentation
        (0xcb00_7100, 24), // 203.0.113.0/24, documentation
        (0xe000_0000, 4),  // 224.0.0.0/4, multicast
        (0xf000_0000, 4),  // 240.0.0.0/4, reserved and broadcast
    ];
    let address = u32::from(ip);

    !RESERVED
        .iter()
        .any(|&(network, prefix)| address >> (32 - prefix) == network >> (32 - prefix))
}

fn embedded_ipv4(ip: Ipv6Addr) -> Option<Ipv4Addr> {
    let octets = ip.octets();

    if octets[..2] == [0x20, 0x02] {
        return Some(Ipv4Addr::new(octets[2], octets[3], octets[4], octets[5]));
    }

    ip.to_ipv4_mapped()
}
