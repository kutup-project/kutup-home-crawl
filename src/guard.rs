//! Only public addresses are fetched: every hostname is resolved here and each address checked,
//! so a page (or a model that read one) can't point the service at the internal network.

use std::net::{IpAddr, Ipv4Addr, SocketAddr};

use url::Url;

/// Resolves the URL's host and returns its addresses if all of them may be contacted.
pub async fn resolve(url: &Url, allow_private: &[String]) -> Result<Vec<SocketAddr>, String> {
    if !matches!(url.scheme(), "http" | "https") {
        return Err("only http and https URLs can be read".into());
    }
    let host = url
        .host_str()
        .ok_or("URL has no host")?
        .trim_matches(['[', ']'])
        .to_ascii_lowercase();
    let port = url.port_or_known_default().ok_or("URL has no port")?;
    let addrs: Vec<SocketAddr> = match host.parse::<IpAddr>() {
        Ok(ip) => vec![SocketAddr::new(ip, port)],
        Err(_) => tokio::net::lookup_host((host.as_str(), port))
            .await
            .map_err(|_| format!("could not resolve {host}"))?
            .collect(),
    };
    if addrs.is_empty() {
        return Err(format!("could not resolve {host}"));
    }
    let allowed = allow_private.iter().any(|h| h.eq_ignore_ascii_case(&host));
    // every address must be public, so a name cannot mix in an internal one
    if !allowed && addrs.iter().any(|a| !is_public(a.ip())) {
        return Err(format!("{host} is not a public address"));
    }
    Ok(addrs)
}

/// True only for globally routable unicast addresses.
pub fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => is_public_v4(v4),
        IpAddr::V6(v6) => {
            let seg = v6.segments();
            // Only global unicast (2000::/3) can be public. Everything else is refused in one
            // step: loopback, unspecified, IPv4-mapped (::ffff:0:0/96) and IPv4-compatible
            // (::/96) addresses, NAT64 (64:ff9b::/96, 64:ff9b:1::/48), unique local, link-local,
            // site-local, multicast.
            if (seg[0] & 0xe000) != 0x2000 {
                return false;
            }
            !((seg[0] == 0x2001 && seg[1] < 0x0200) // IETF protocol assignments, incl. Teredo (carries an IPv4 address)
                || (seg[0] == 0x2001 && seg[1] == 0x0db8) // documentation
                || seg[0] == 0x2002 // 6to4 (carries an IPv4 address)
                || (seg[0] == 0x3fff && seg[1] < 0x1000)) // documentation 3fff::/20
        }
    }
}

fn is_public_v4(ip: Ipv4Addr) -> bool {
    let o = ip.octets();
    !(ip.is_private()
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_broadcast()
        || ip.is_documentation()
        || ip.is_unspecified()
        || ip.is_multicast()
        || o[0] == 0
        || (o[0] == 100 && (o[1] & 0xc0) == 64) // CGNAT 100.64/10
        || (o[0] == 192 && o[1] == 0 && o[2] == 0) // IETF protocol assignments
        || (o[0] == 198 && (o[1] & 0xfe) == 18) // benchmarking 198.18/15
        || o[0] >= 240) // reserved
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn public_address_rules() {
        for bad in [
            "127.0.0.1",
            "10.0.0.16",
            "192.168.1.1",
            "172.20.0.1",
            "100.100.100.100",
            "169.254.169.254",
            "0.0.0.0",
            "255.255.255.255",
            "224.0.0.1",
            "::1",
            "fd12:3456:789a::1",
            "fe80::1",
            "::ffff:10.0.0.1",
            "::ffff:127.0.0.1",
            "::10.0.0.1",
            "::",
            "64:ff9b::a00:1",
            "64:ff9b:1::a00:1",
            "2002:a00:1::1",
            "2001:0:a00:1::1",
            "2001:db8::1",
            "3fff::1",
            "fec0::1",
            "ff02::1",
            "192.0.0.8",
            "198.18.0.1",
            "240.0.0.1",
        ] {
            assert!(!is_public(bad.parse().unwrap()), "{bad} must be refused");
        }
        for good in ["1.1.1.1", "140.82.112.3", "2606:4700:4700::1111"] {
            assert!(is_public(good.parse().unwrap()), "{good} must be allowed");
        }
    }

    #[tokio::test]
    async fn refuses_internal_targets() {
        for u in [
            "http://127.0.0.1:8090/",
            "http://10.0.0.16/",
            "http://[::1]/",
            "file:///etc/passwd",
            "http://localhost/",
            "ftp://example.com/",
            // other spellings of internal addresses: the URL parser turns them into plain IPv4
            "http://2130706433/",
            "http://0x7f000001/",
            "http://0177.0.0.1/",
            "http://127.1/",
            "http://0/",
            "http://[::ffff:7f00:1]/",
            "http://[::ffff:10.0.0.1]/",
            "http://[::127.0.0.1]/",
            // credentials do not change which host is contacted
            "http://example.com@127.0.0.1/",
            "http://example.com:80@10.0.0.1/",
            "http://LOCALHOST./",
        ] {
            let url = Url::parse(u).unwrap();
            assert!(resolve(&url, &[]).await.is_err(), "{u} must be refused");
        }
        let url = Url::parse("http://127.0.0.1:1/").unwrap();
        assert!(
            resolve(&url, &["127.0.0.1".into()]).await.is_ok(),
            "explicitly allowed hosts pass"
        );
    }
}
