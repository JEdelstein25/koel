use app::services::network::{Network, is_public_ip};

use crate::support::{PUBLIC, Stub, ip};

fn network() -> Network {
    Network::with_resolver(
        Stub::default()
            .answer("example.com", &[&[PUBLIC, "2606:2800:21f:cb07:6820:80da:af6b:8b2c"]])
            .answer("mixed.test", &[&[PUBLIC, "10.0.0.1"]]),
    )
}

#[laravel::test]
async fn rejects_private_ips() {
    for host in [
        "127.0.0.1",
        "192.168.1.1",
        "10.0.0.1",
        "169.254.1.1",
        "::1",
        "[::1]",
        "[fd00::1]",
    ] {
        assert!(
            !Network::with_resolver(Stub::public()).is_public_host(host).await,
            "{host}"
        );
    }
}

#[laravel::test]
async fn accepts_public_host() {
    assert!(network().is_public_host("example.com").await);
}

#[laravel::test]
async fn rejects_unresolvable_host() {
    assert!(!network().is_public_host("this-host-does-not-exist.invalid").await);
    assert!(!Network::new().is_public_host("this-host-does-not-exist.invalid").await);
}

#[laravel::test]
async fn rejects_a_host_with_any_private_answer() {
    assert!(network().resolve_to_public_ips("mixed.test").await.is_empty());
}

#[laravel::test]
async fn the_system_resolver_answers_are_checked_too() {
    assert!(!Network::new().is_public_host("localhost").await);
}

#[laravel::test]
async fn is_safe_url_accepts_public_http_url() {
    assert!(network().is_safe_url("https://example.com/feed.xml").await);
    assert!(network().is_safe_url("http://example.com/feed.xml").await);
}

#[laravel::test]
async fn is_safe_url_rejects_unsafe_url() {
    // Every host resolves to a public address, so only the URL itself can fail the check.
    let network = Network::with_resolver(Stub::public());

    for url in [
        "http://169.254.169.254/latest/meta-data/",
        "http://127.0.0.1/admin",
        "http://192.168.1.1/secrets",
        "http://10.0.0.1/internal",
        "http://[::1]/admin",
        "file:///etc/passwd",
        "ftp://example.com/feed",
        "gopher://example.com/feed",
        "example.com/feed",
        "http:///path",
        "",
        "not a url at all",
    ] {
        assert!(!network.is_safe_url(url).await, "{url}");
    }
}

#[laravel::test]
async fn rejects_ipv6_transition_wrappers_of_private_ips() {
    let network = Network::with_resolver(Stub::public());

    for wrapper in [
        "64:ff9b::7f00:1",
        "64:ff9b::a9fe:a9fe",
        "64:ff9b::a00:1",
        "2002:a00:1::",
        "2002:7f00:1::",
        "2002:a9fe:a9fe::",
    ] {
        assert!(!network.is_public_host(wrapper).await, "{wrapper}");
        assert!(network.resolve_to_public_ips(wrapper).await.is_empty(), "{wrapper}");
    }
}

#[laravel::test]
async fn rejects_ipv4_literals_that_parsers_disagree_on() {
    // The resolver would call any host public, so the literal itself must be refused.
    let network = Network::with_resolver(Stub::public());

    for literal in [
        "0177.0.0.1",
        "0000177.0.0.1",
        "010.0.0.1",
        "1.2.3.04",
        "0x7f.0.0.1",
        "2130706433",
    ] {
        assert!(!network.is_public_host(literal).await, "{literal}");
        assert!(network.resolve_to_public_ips(literal).await.is_empty(), "{literal}");
        assert!(
            !network.is_safe_url(&format!("http://{literal}:8099/internal")).await,
            "{literal}"
        );
    }
}

#[laravel::test]
async fn accepts_ipv6_literals_regardless_of_textual_form() {
    let expected = [ip("2606:4700:4700::1111")];

    assert_eq!(network().resolve_to_public_ips("2606:4700:4700::1111").await, expected);
    assert_eq!(
        network().resolve_to_public_ips("2606:4700:4700:0:0:0:0:1111").await,
        expected
    );
}

#[laravel::test]
async fn accepts_bracketed_ipv6_literals() {
    assert_eq!(
        network().resolve_to_public_ips("[2606:4700:4700::1111]").await,
        [ip("2606:4700:4700::1111")]
    );
    assert!(network().is_public_host("[2606:4700:4700::1111]").await);
    assert!(network().is_safe_url("https://[2606:4700:4700::1111]/feed.xml").await);
    assert!(
        network()
            .is_safe_url("https://[2606:4700:4700:0:0:0:0:1111]:8443/feed.xml")
            .await
    );
}

#[laravel::test]
async fn rejects_bracketed_ipv4_literal() {
    assert!(network().resolve_to_public_ips("[8.8.8.8]").await.is_empty());
    assert!(!network().is_safe_url("https://[8.8.8.8]/feed.xml").await);
}

#[laravel::test]
async fn resolve_to_public_ips_handles_literals_and_hosts() {
    assert_eq!(network().resolve_to_public_ips("8.8.8.8").await, [ip("8.8.8.8")]);
    assert!(network().resolve_to_public_ips("127.0.0.1").await.is_empty());
    assert_eq!(
        network().resolve_to_public_ips("example.com").await,
        [ip(PUBLIC), ip("2606:2800:21f:cb07:6820:80da:af6b:8b2c")]
    );
    assert!(
        network()
            .resolve_to_public_ips("this-host-does-not-exist.invalid")
            .await
            .is_empty()
    );
}

#[laravel::test]
async fn resolve_url_to_public_ips_resolves_the_url_host() {
    assert_eq!(
        network()
            .resolve_url_to_public_ips("https://user:pw@example.com:8443/feed?x=1")
            .await,
        [ip(PUBLIC), ip("2606:2800:21f:cb07:6820:80da:af6b:8b2c")]
    );
}

#[test]
fn classifies_addresses_at_the_edges_of_the_reserved_ranges() {
    let public = [
        "172.15.255.255",
        "172.32.0.0",
        "100.63.255.255",
        "100.128.0.0",
        "198.17.255.255",
        "198.20.0.0",
        "223.255.255.255",
        "2000::",
        "3fff:ffff::",
        "::ffff:8.8.8.8",
        "2002:808:808::",
        "2001:db8::1",
    ];
    let private = [
        "172.16.0.0",
        "172.31.255.255",
        "100.64.0.0",
        "100.127.255.255",
        "198.18.0.0",
        "198.19.255.255",
        "224.0.0.0",
        "255.255.255.255",
        "0.1.2.3",
        "1fff:ffff::",
        "4000::",
        "::",
        "::ffff:127.0.0.1",
        "64:ff9b::808:808",
        "fe80::1",
        "ff02::1",
    ];

    for address in public {
        assert!(is_public_ip(ip(address)), "{address} should be public");
    }
    for address in private {
        assert!(!is_public_ip(ip(address)), "{address} should not be public");
    }
}
