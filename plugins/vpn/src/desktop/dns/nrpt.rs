//! Name Resolution Policy Table rules as registry values, built as plain
//! data so they are checked on every host.
//!
//! A rule is a subkey of `DnsPolicyConfig` whose `Name` lists namespaces
//! (`.acme.internal` matches the domain and every name under it, `.`
//! matches every name) and whose `GenericDNSServers` lists the servers
//! (port 53 only; Windows has no port for NRPT servers).

use std::net::IpAddr;

use super::DnsRouting;

/// Local NRPT rules (`HKLM`).
pub(crate) const LOCAL_KEY: &str =
    r"SYSTEM\CurrentControlSet\Services\Dnscache\Parameters\DnsPolicyConfig";
/// Group Policy NRPT rules (`HKLM`); when this key holds rules, Windows
/// ignores the local ones, so rules go here instead.
pub(crate) const POLICY_KEY: &str =
    r"SOFTWARE\Policies\Microsoft\Windows NT\DNSClient\DnsPolicyConfig";
/// Windows handles rules of up to this many namespaces reliably.
const MAX_NAMESPACES: usize = 50;
/// `ConfigOptions`: generic DNS servers.
const CONFIG_GENERIC_SERVERS: u32 = 0x8;
/// `Version` of the rule format.
const RULE_VERSION: u32 = 2;

/// A registry value.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum RegValue {
    Dword(u32),
    Sz(String),
    MultiSz(Vec<String>),
}

impl RegValue {
    /// The value's bytes as `RegSetValueExW` takes them (UTF-16LE with
    /// terminating NULs for strings).
    pub(crate) fn bytes(&self) -> Vec<u8> {
        let utf16 = |units: Vec<u16>| units.into_iter().flat_map(u16::to_le_bytes).collect();
        match self {
            Self::Dword(value) => value.to_le_bytes().to_vec(),
            Self::Sz(text) => utf16(text.encode_utf16().chain([0]).collect()),
            Self::MultiSz(items) => utf16(
                items
                    .iter()
                    .flat_map(|item| item.encode_utf16().chain([0]))
                    .chain([0])
                    .collect(),
            ),
        }
    }
}

/// The namespaces of `routing`, in rules of at most [`MAX_NAMESPACES`].
pub(crate) fn namespaces(routing: &DnsRouting) -> Vec<Vec<String>> {
    let mut all: Vec<String> = routing
        .domains()
        .iter()
        .map(|domain| format!(".{domain}"))
        .collect();
    if routing.is_default_route() {
        all.push(".".to_owned());
    }
    all.chunks(MAX_NAMESPACES).map(<[String]>::to_vec).collect()
}

/// The values of one rule sending `namespaces` to `server`.
pub(crate) fn rule_values(namespaces: &[String], server: IpAddr) -> Vec<(&'static str, RegValue)> {
    vec![
        ("Version", RegValue::Dword(RULE_VERSION)),
        ("Name", RegValue::MultiSz(namespaces.to_vec())),
        ("GenericDNSServers", RegValue::Sz(server.to_string())),
        ("ConfigOptions", RegValue::Dword(CONFIG_GENERIC_SERVERS)),
        ("Comment", RegValue::Sz("istmo-vpn".to_owned())),
        ("DisplayName", RegValue::Sz(String::new())),
        ("IPSECCARestriction", RegValue::Sz(String::new())),
    ]
}

/// The adapter's `SearchList`: the domains Windows appends to names without
/// a dot; `None` without any.
pub(crate) fn search_list(routing: &DnsRouting) -> Option<String> {
    let domains = routing.search_domains();
    (!domains.is_empty()).then(|| domains.join(","))
}

/// The subkey name of rule `n` for the interface with `luid`.
pub(crate) fn rule_name(luid: u64, n: usize) -> String {
    format!("{{istmo-vpn-{luid:016x}-{n}}}")
}

/// `{XXXXXXXX-XXXX-XXXX-XXXX-XXXXXXXXXXXX}` for a GUID given as its
/// fields.
pub(crate) fn guid_string(data1: u32, data2: u16, data3: u16, data4: [u8; 8]) -> String {
    format!(
        "{{{data1:08X}-{data2:04X}-{data3:04X}-{:02X}{:02X}-{:02X}{:02X}{:02X}{:02X}{:02X}{:02X}}}",
        data4[0], data4[1], data4[2], data4[3], data4[4], data4[5], data4[6], data4[7]
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builds_rules() {
        let routing = DnsRouting::new("100.100.100.100:53".parse().unwrap())
            .domain("acme.internal")
            .default_route(true);
        assert_eq!(
            namespaces(&routing),
            vec![vec![".acme.internal".to_owned(), ".".to_owned()]]
        );
        let many = (0..120).fold(DnsRouting::new("10.0.0.1:53".parse().unwrap()), |r, i| {
            r.domain(format!("d{i}.example"))
        });
        let chunks = namespaces(&many);
        assert_eq!(
            chunks.iter().map(Vec::len).collect::<Vec<_>>(),
            vec![50, 50, 20]
        );

        let values = rule_values(
            &[".acme.internal".to_owned()],
            "100.100.100.100".parse().unwrap(),
        );
        assert!(values.contains(&("ConfigOptions", RegValue::Dword(8))));
        assert!(values.contains(&(
            "GenericDNSServers",
            RegValue::Sz("100.100.100.100".to_owned())
        )));
        assert_eq!(rule_name(0xab, 1), "{istmo-vpn-00000000000000ab-1}");
        assert!(LOCAL_KEY.ends_with(r"Dnscache\Parameters\DnsPolicyConfig"));
        assert!(POLICY_KEY.ends_with(r"DNSClient\DnsPolicyConfig"));
    }

    #[test]
    fn lists_the_search_domains() {
        let routing = DnsRouting::new("100.100.100.100:53".parse().unwrap()).domain("a.example");
        assert_eq!(search_list(&routing), None);
        let routing = routing
            .search_domain("acme.internal")
            .search_domain("b.example");
        assert_eq!(
            search_list(&routing).as_deref(),
            Some("acme.internal,b.example")
        );
    }

    #[test]
    fn encodes_registry_values() {
        assert_eq!(RegValue::Dword(8).bytes(), vec![8, 0, 0, 0]);
        assert_eq!(RegValue::Sz("a".to_owned()).bytes(), vec![b'a', 0, 0, 0]);
        assert_eq!(
            RegValue::MultiSz(vec!["a".to_owned(), "b".to_owned()]).bytes(),
            vec![b'a', 0, 0, 0, b'b', 0, 0, 0, 0, 0]
        );
        assert_eq!(
            guid_string(0x1234_5678, 0x9abc, 0xdef0, [1, 2, 3, 4, 5, 6, 7, 8]),
            "{12345678-9ABC-DEF0-0102-030405060708}"
        );
    }
}
