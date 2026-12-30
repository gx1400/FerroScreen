// SPDX-License-Identifier: GPL-3.0-or-later
//! Why the upstream couldn't be used, in the classes the helper's own "Can't
//! reach the hotspot" page tells apart (#12, FS-FR-24). Every failure of the
//! upstream carries its class in [`FAILURE_HEADER`], so the page's retry can
//! tell a failure from an answer; the page itself is the next part of #12.

use std::net::{IpAddr, Ipv4Addr, Ipv6Addr};

/// Set on every failure that has a class, with the class key. Removed from
/// the upstream's answers, so only the helper sets it.
pub const FAILURE_HEADER: &str = "x-ferroscreen-failure";

/// Why the upstream couldn't be used (#12 UI criteria line 9).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Class {
    /// The screen has no network: no route, or no address of its own.
    Network,
    /// The connection was refused.
    Refused,
    /// No answer in time.
    Timeout,
    /// The upstream's name didn't resolve.
    Dns,
    /// The TLS handshake failed, the certificate included.
    Tls,
    /// Something answered, but not with HTTP the helper can use.
    Wrong,
}

impl Class {
    #[must_use]
    pub fn key(self) -> &'static str {
        match self {
            Self::Network => "network",
            Self::Refused => "refused",
            Self::Timeout => "timeout",
            Self::Dns => "dns",
            Self::Tls => "tls",
            Self::Wrong => "wrong",
        }
    }
}

/// The screen's own addresses, IPv4 first, without loopback and link-local
/// ones. Read from procfs: the standard library can't list interfaces.
#[must_use]
pub fn addresses() -> Vec<IpAddr> {
    let read = |path| std::fs::read_to_string(path).unwrap_or_default();
    let mut all = local_v4(&read("/proc/net/fib_trie"));
    all.extend(global_v6(&read("/proc/net/if_inet6")));
    all
}

/// The `/32 host LOCAL` entries of the kernel's routing trie: the addresses
/// on the box's own interfaces.
fn local_v4(trie: &str) -> Vec<IpAddr> {
    let mut found = Vec::new();
    let mut last: Option<Ipv4Addr> = None;
    for line in trie.lines() {
        let line = line.trim_start_matches([' ', '|', '+', '-']);
        if let Ok(ip) = line.trim().parse::<Ipv4Addr>() {
            last = Some(ip);
        } else if line.contains("/32 host LOCAL")
            && let Some(ip) = last.filter(|ip| !ip.is_loopback() && !ip.is_link_local())
            && !found.contains(&IpAddr::V4(ip))
        {
            found.push(IpAddr::V4(ip));
        }
    }
    found
}

/// Global IPv6 addresses: 32 hex digits, then the index, prefix, scope.
fn global_v6(table: &str) -> Vec<IpAddr> {
    let mut found = Vec::new();
    for line in table.lines() {
        let mut fields = line.split_whitespace();
        let hex = fields.next().unwrap_or_default();
        let scope = fields.nth(2);
        let Ok(bits) = u128::from_str_radix(hex, 16) else {
            continue;
        };
        let ip = Ipv6Addr::from(bits);
        if hex.len() == 32 && scope == Some("00") && !ip.is_loopback() {
            found.push(IpAddr::V6(ip));
        }
    }
    found
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_screens_addresses_are_read_from_procfs() {
        let trie = "Main:\n  +-- 0.0.0.0/0 3 0 5\n     |-- 0.0.0.0\n        /0 universe UNICAST\n\
                    Local:\n     |-- 10.0.0.5\n        /32 host LOCAL\n     |-- 127.0.0.1\n\
                    \x20       /32 host LOCAL\n     |-- 10.0.0.255\n        /32 link BROADCAST\n\
                    \x20    |-- 10.0.0.5\n        /32 host LOCAL\n     |-- 169.254.7.9\n\
                    \x20       /32 host LOCAL\n";
        assert_eq!(local_v4(trie), [IpAddr::V4(Ipv4Addr::new(10, 0, 0, 5))]);
        let v6 = "00000000000000000000000000000001 01 80 10 80 lo\n\
                  fe800000000000000000000000000001 02 40 20 80 eth0\n\
                  20010db8000000000000000000000002 02 40 00 00 eth0\nbad line\n";
        let want: IpAddr = "2001:db8::2".parse().unwrap_or_else(|e| panic!("{e}"));
        assert_eq!(global_v6(v6), [want]);
        // Whatever the box: never a loopback or IPv4 link-local address.
        let v4_link_local = |ip: &IpAddr| matches!(ip, IpAddr::V4(v4) if v4.is_link_local());
        assert!(
            addresses()
                .iter()
                .all(|ip| !ip.is_loopback() && !v4_link_local(ip))
        );
    }

    #[test]
    fn every_class_has_its_own_key() {
        let keys = [
            Class::Network,
            Class::Refused,
            Class::Timeout,
            Class::Dns,
            Class::Tls,
            Class::Wrong,
        ]
        .map(Class::key);
        assert_eq!(
            keys,
            ["network", "refused", "timeout", "dns", "tls", "wrong"]
        );
    }
}
