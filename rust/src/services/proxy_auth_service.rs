//! Port of app/Services/Auth/ProxyAuthService.php: signing in the user a trusted reverse proxy
//! names in a header. It is a Plus feature: the caller (the index page, as PHP's
//! `IndexController`) checks Plus and `PROXY_AUTH_ENABLED` first, and logs the user in.

use std::net::{Ipv4Addr, Ipv6Addr, SocketAddr};

use axum::extract::ConnectInfo;
use laravel::http::Request;

use crate::config::koel::ProxyAuth;
use crate::helpers::php;
use crate::models::User;
use crate::services::user_service::{self, SsoUser};

/// `tryGetProxyAuthenticatedUserFromRequest`: the user the request's user header names, created or
/// updated as a `Reverse Proxy` SSO user, when the request comes straight from an address
/// `PROXY_AUTH_ALLOW_LIST` allows (`REMOTE_ADDR`, not the client `X-Forwarded-For` names). Otherwise
/// none, with PHP's warning; a failure to save the user is logged as an error.
pub async fn try_get_proxy_authenticated_user_from_request(request: &Request) -> Option<User> {
    let config = laravel::config().section::<ProxyAuth>().clone();
    let remote_addr = request
        .extension::<ConnectInfo<SocketAddr>>()
        .map(|info| info.0.ip().to_string());
    let allow_list: Vec<String> = config
        .allow_list
        .iter()
        .map(|entry| php::trim(entry).to_owned())
        .collect();

    let allowed = remote_addr
        .as_deref()
        .is_some_and(|address| check_ip(address, &allow_list));
    if !allowed {
        tracing::warn!(
            remote_addr,
            allow_list = ?allow_list,
            "[ProxyAuth] Remote address not in allow list"
        );
        return None;
    }

    let Some(identifier) = header(request, &config.user_header) else {
        tracing::warn!(
            expected_header = config.user_header,
            remote_addr,
            "[ProxyAuth] User header not present on request"
        );
        return None;
    };

    match user_service::create_or_update_user_from_sso(sso_user(request, &config, identifier)).await {
        Ok(user) => Some(user),
        Err(error) => {
            tracing::error!(
                exception = %error,
                expected_header = config.user_header,
                remote_addr,
                "[ProxyAuth] Failed to create or update user from SSO headers"
            );
            None
        }
    }
}

/// `SsoUser::fromProxyAuthRequest`: the identifier is the email when it is one, and the name when
/// the preferred-name header is missing.
fn sso_user(request: &Request, config: &ProxyAuth, identifier: String) -> SsoUser {
    let email = if php::filter_validate_email(&identifier) {
        identifier.clone()
    } else {
        format!("{identifier}@reverse.proxy")
    };

    SsoUser {
        provider: "Reverse Proxy".to_owned(),
        name: header(request, &config.preferred_name_header).unwrap_or_else(|| identifier.clone()),
        id: identifier,
        email,
        avatar: None,
    }
}

/// `$request->header($name)` where PHP takes it as true: not missing, `""` or `"0"`. Proxies send
/// names in UTF-8, which `Request::header` would refuse as not ASCII.
fn header(request: &Request, name: &str) -> Option<String> {
    request
        .headers()
        .get(name)
        .map(|value| String::from_utf8_lossy(value.as_bytes()).into_owned())
        .filter(|value| php::truthy(value))
}

/// Symfony's `IpUtils::checkIp`: whether the address is one of the IPv4 or IPv6 addresses or
/// networks (CIDR) listed. An IPv4-mapped IPv6 address also matches IPv4 entries as the address it
/// embeds.
fn check_ip(address: &str, list: &[String]) -> bool {
    if address.matches(':').count() > 1 {
        let embedded = address.parse::<Ipv6Addr>().ok().and_then(|ip| ip.to_ipv4_mapped());

        list.iter().any(|entry| {
            check_ip6(address, entry)
                || embedded.is_some_and(|ip| !entry.contains(':') && check_ip4(&ip.to_string(), entry))
        })
    } else {
        list.iter().any(|entry| check_ip4(address, entry))
    }
}

/// `IpUtils::checkIp4`. `/0` matches any address when the network's address is valid.
fn check_ip4(address: &str, entry: &str) -> bool {
    let Ok(address) = address.parse::<Ipv4Addr>() else {
        return false;
    };
    let (network, prefix) = match entry.split_once('/') {
        Some((network, "0")) => return network.parse::<Ipv4Addr>().is_ok(),
        Some((network, prefix)) => match prefix.parse::<u32>() {
            Ok(prefix) if prefix <= 32 => (network, prefix),
            _ => return false,
        },
        None => (entry, 32),
    };
    let Ok(network) = network.parse::<Ipv4Addr>() else {
        return false;
    };

    matches_prefix(u32::from(address).into(), u32::from(network).into(), prefix, 32)
}

/// `IpUtils::checkIp6`. `/0` matches any address when the network's address is valid.
fn check_ip6(address: &str, entry: &str) -> bool {
    let Ok(address) = address.parse::<Ipv6Addr>() else {
        return false;
    };
    let (network, prefix) = match entry.split_once('/') {
        Some((network, prefix)) => {
            if network.parse::<Ipv6Addr>().is_err() {
                return false;
            }
            if prefix == "0" {
                return true;
            }
            match prefix.parse::<u32>() {
                Ok(prefix) if (1..=128).contains(&prefix) => (network, prefix),
                _ => return false,
            }
        }
        None => (entry, 128),
    };
    let Ok(network) = network.parse::<Ipv6Addr>() else {
        return false;
    };

    matches_prefix(u128::from(address), u128::from(network), prefix, 128)
}

/// Whether the first `prefix` of `width` bits of the two addresses are the same.
fn matches_prefix(address: u128, network: u128, prefix: u32, width: u32) -> bool {
    prefix == 0 || (address ^ network) >> (width - prefix) == 0
}

#[cfg(test)]
mod tests {
    use super::check_ip;

    fn allowed(address: &str, list: &[&str]) -> bool {
        check_ip(
            address,
            &list.iter().map(|entry| (*entry).to_owned()).collect::<Vec<_>>(),
        )
    }

    #[test]
    fn checks_addresses_as_symfony_does() {
        assert!(allowed("192.168.1.127", &["192.168.1.0/24"]));
        assert!(!allowed("192.168.2.1", &["192.168.1.0/24"]));
        assert!(allowed("10.0.0.1", &["", "10.0.0.1"]));
        assert!(!allowed("10.0.0.2", &["10.0.0.1"]));
        assert!(allowed("8.8.8.8", &["1.2.3.4/0"]));
        assert!(!allowed("8.8.8.8", &["1.2.3.4/33", "1.2.3.4/x", "not an ip/8"]));
        assert!(allowed("172.31.255.255", &["172.16.0.0/12"]));
        assert!(!allowed("172.32.0.0", &["172.16.0.0/12"]));
        assert!(!allowed("192.168.1.1", &[""]));

        assert!(allowed("2001:db8::1", &["2001:db8::/32"]));
        assert!(!allowed("2001:db9::1", &["2001:db8::/32"]));
        assert!(allowed("fe80::1:2", &["fe80::1:2"]));
        assert!(allowed("2a00::1", &["::/0"]));
        assert!(!allowed("2001:db8::1", &["2001:db8::/129", "192.168.1.0/24"]));
        assert!(allowed("2001:db8:ffff::1", &["2001:db8:f000::/36"]));
        assert!(!allowed("2001:db8:0fff::1", &["2001:db8:f000::/36"]));

        // An IPv4-mapped address matches IPv4 networks as the host it embeds, and IPv4 addresses
        // never match IPv6 entries.
        assert!(allowed("::ffff:192.168.1.127", &["192.168.1.0/24"]));
        assert!(!allowed("192.168.1.127", &["::ffff:192.168.1.0/120"]));
    }
}
