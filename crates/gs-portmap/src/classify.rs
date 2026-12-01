//! Classification of the external address reported by a UPnP gateway.

use std::net::Ipv4Addr;

/// How usable a gateway's external IPv4 address is for an inbound UDP tunnel.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum IpClass {
    /// A globally routable IPv4 address; a port mapping can work.
    Public,
    /// A non-public address (RFC 1918, loopback, link-local, documentation,
    /// benchmarking, reserved, multicast, or unspecified). Inbound traffic is
    /// not routable from the internet.
    Private,
    /// An address in `100.64.0.0/10` (carrier-grade NAT, RFC 6598).
    CarrierGradeNat,
}

/// Classifies the external address reported by a gateway.
///
/// `100.64.0.0/10` is checked first because it is not an RFC 1918 private
/// range, and telling CGNAT apart from ordinary private addressing matters for
/// the user-facing "needs relay" reason.
///
/// `Ipv4Addr::is_global` and `Ipv4Addr::is_shared` are still unstable, so the
/// special-purpose ranges are listed explicitly.
#[must_use]
pub fn classify_ip(ip: Ipv4Addr) -> IpClass {
    let [first, second, _, _] = ip.octets();
    if first == 100 && (64..=127).contains(&second) {
        return IpClass::CarrierGradeNat;
    }
    if is_public(ip) {
        IpClass::Public
    } else {
        IpClass::Private
    }
}

/// Returns true only for addresses that can be reached from the public
/// internet. Documentation, benchmarking, and protocol-assignment ranges are
/// deliberately treated as non-public: they cannot carry a real session.
fn is_public(ip: Ipv4Addr) -> bool {
    let [first, second, third, _] = ip.octets();
    !(ip.is_unspecified()
        || ip.is_loopback()
        || ip.is_private()
        || ip.is_link_local()
        || ip.is_multicast()
        || ip.is_broadcast()
        || ip.is_documentation()
        // "This network" 0.0.0.0/8.
        || first == 0
        // Reserved 240.0.0.0/4, including the limited broadcast address.
        || first >= 240
        // IETF protocol assignments 192.0.0.0/24.
        || (first == 192 && second == 0 && third == 0)
        // Deprecated 6to4 relay anycast 192.88.99.0/24.
        || (first == 192 && second == 88 && third == 99)
        // Benchmarking 198.18.0.0/15.
        || (first == 198 && (second == 18 || second == 19)))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn ip(text: &str) -> Ipv4Addr {
        text.parse().unwrap()
    }

    #[test]
    fn carrier_grade_nat_boundaries_are_inclusive() {
        let cases = [
            ("100.63.255.255", IpClass::Public),
            ("100.64.0.0", IpClass::CarrierGradeNat),
            ("100.64.0.1", IpClass::CarrierGradeNat),
            ("100.100.100.100", IpClass::CarrierGradeNat),
            ("100.127.255.255", IpClass::CarrierGradeNat),
            ("100.128.0.0", IpClass::Public),
        ];
        for (text, expected) in cases {
            assert_eq!(classify_ip(ip(text)), expected, "{text}");
        }
    }

    #[test]
    fn rfc1918_private_boundaries_are_inclusive() {
        let cases = [
            ("9.255.255.255", IpClass::Public),
            ("10.0.0.0", IpClass::Private),
            ("10.255.255.255", IpClass::Private),
            ("11.0.0.0", IpClass::Public),
            ("172.15.255.255", IpClass::Public),
            ("172.16.0.0", IpClass::Private),
            ("172.31.255.255", IpClass::Private),
            ("172.32.0.0", IpClass::Public),
            ("192.167.255.255", IpClass::Public),
            ("192.168.0.0", IpClass::Private),
            ("192.168.255.255", IpClass::Private),
            ("192.169.0.0", IpClass::Public),
        ];
        for (text, expected) in cases {
            assert_eq!(classify_ip(ip(text)), expected, "{text}");
        }
    }

    #[test]
    fn public_addresses_are_recognized() {
        for text in [
            "1.1.1.1",
            "8.8.8.8",
            "100.128.0.1",
            "172.32.0.1",
            "203.0.114.1",
            "223.255.255.255",
        ] {
            assert_eq!(classify_ip(ip(text)), IpClass::Public, "{text}");
        }
    }

    #[test]
    fn special_purpose_addresses_are_not_public() {
        let cases = [
            ("0.0.0.0", IpClass::Private),
            ("0.1.2.3", IpClass::Private),
            ("127.0.0.1", IpClass::Private),
            ("169.254.1.1", IpClass::Private),
            ("192.0.0.1", IpClass::Private),
            ("192.0.2.1", IpClass::Private),
            ("192.88.99.1", IpClass::Private),
            ("198.18.0.1", IpClass::Private),
            ("198.19.255.255", IpClass::Private),
            ("198.20.0.0", IpClass::Public),
            ("198.51.100.1", IpClass::Private),
            ("203.0.113.1", IpClass::Private),
            ("224.0.0.1", IpClass::Private),
            ("240.0.0.1", IpClass::Private),
            ("255.255.255.255", IpClass::Private),
        ];
        for (text, expected) in cases {
            assert_eq!(classify_ip(ip(text)), expected, "{text}");
        }
    }
}
