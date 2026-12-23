//! Linux: the forwarding sysctls, then one nftables `inet` table per
//! tunnel, or iptables / ip6tables rules where `nft` does not work.

use std::fmt::Write as _;
use std::fs;
use std::io;
use std::path::Path;

use super::{
    Forwarding, ForwardingBackend, ForwardingConfig, ForwardingError, Undo, find_tool, run,
};
use crate::desktop::IpPrefix;

const IPV4_FORWARD: &str = "/proc/sys/net/ipv4/ip_forward";
const IPV6_FORWARD: &str = "/proc/sys/net/ipv6/conf/all/forwarding";
const IPV6_CONF: &str = "/proc/sys/net/ipv6/conf";

/// nftables when `nft` answers, else iptables.
pub(super) fn detect() -> Result<ForwardingBackend, ForwardingError> {
    if let Some(nft) = find_tool("nft")
        && run(
            "probe nftables",
            &nft.to_string_lossy(),
            &["list", "tables"],
            None,
        )
        .is_ok()
    {
        return Ok(ForwardingBackend::Nftables);
    }
    if let Some(iptables) = find_tool("iptables")
        && run(
            "probe iptables",
            &iptables.to_string_lossy(),
            &["-w", "-t", "nat", "-S", "POSTROUTING"],
            None,
        )
        .is_ok()
    {
        return Ok(ForwardingBackend::Iptables);
    }
    Err(ForwardingError::NoBackend)
}

#[expect(
    clippy::unused_async,
    reason = "the forwarding entry points are async on every platform"
)]
pub(super) async fn apply(
    forwarding: &mut Forwarding,
    config: &ForwardingConfig,
) -> Result<(), ForwardingError> {
    let mut turned_on = Families::default();
    if config.uses(false) {
        turned_on.v4 = switch_on(forwarding, IPV4_FORWARD)?;
    }
    if config.uses(true) {
        // Turning forwarding on stops the kernel from taking router
        // advertisements on interfaces with `accept_ra = 1`; `2` keeps them,
        // so the host does not lose its IPv6 default route. A host that
        // forwards already lives without them, and may not let its switches
        // be written (containers mount `/proc/sys` read-only).
        if read_switch(IPV6_FORWARD)? != "1" {
            keep_router_advertisements(forwarding)?;
        }
        turned_on.v6 = switch_on(forwarding, IPV6_FORWARD)?;
    }
    let rules = Rules {
        tunnel: forwarding.tunnel.name().to_owned(),
        config,
        turned_on,
    };
    match forwarding.backend {
        ForwardingBackend::Nftables => apply_nft(forwarding, &rules),
        ForwardingBackend::Iptables => apply_iptables(forwarding, &rules),
        ForwardingBackend::Pf | ForwardingBackend::WinNat => {
            Err(ForwardingError::Unsupported("this backend"))
        }
    }
}

pub(super) fn undo(undo: &Undo) -> Result<(), ForwardingError> {
    match undo {
        Undo::Sysctl { key, previous } => {
            if !key.starts_with("/proc/sys/") {
                return Ok(());
            }
            match fs::write(key, format!("{previous}\n")) {
                Err(error) if error.kind() != io::ErrorKind::NotFound => {
                    Err(ForwardingError::Switch {
                        key: key.clone(),
                        source: error,
                    })
                }
                // An interface that went away took its switch with it.
                _ => Ok(()),
            }
        }
        Undo::NftTable { name } => {
            let Some(nft) = find_tool("nft") else {
                return Err(ForwardingError::NoBackend);
            };
            let nft = nft.to_string_lossy();
            // `destroy` would ignore a missing table but needs nft 1.0.8;
            // a listing tells whether there is anything to delete.
            if run(
                "find the table",
                &nft,
                &["list", "table", "inet", name],
                None,
            )
            .is_err()
            {
                return Ok(());
            }
            run(
                "delete the table",
                &nft,
                &["delete", "table", "inet", name],
                None,
            )
            .map(drop)
        }
        Undo::Iptables {
            binary,
            table,
            chain,
            rule,
        } => {
            let mut args = vec!["-w", "-t", table, "-C", chain];
            args.extend(rule.iter().map(String::as_str));
            if run("find the rule", binary, &args, None).is_err() {
                return Ok(());
            }
            args[3] = "-D";
            run("delete the rule", binary, &args, None).map(drop)
        }
        Undo::PfAnchor { .. }
        | Undo::PfToken { .. }
        | Undo::WinNat { .. }
        | Undo::WinForwarding { .. } => Ok(()),
    }
}

/// Families whose forwarding this setup turned on.
#[derive(Debug, Default, Clone, Copy)]
struct Families {
    v4: bool,
    v6: bool,
}

/// Sets `key` to 1, recording its previous value; whether it was off.
fn switch_on(forwarding: &mut Forwarding, key: &str) -> Result<bool, ForwardingError> {
    let previous = read_switch(key)?;
    if previous == "1" {
        return Ok(false);
    }
    forwarding.record(Undo::Sysctl {
        key: key.to_owned(),
        previous,
    })?;
    if let Err(source) = fs::write(key, "1\n") {
        forwarding.unrecord()?;
        return Err(ForwardingError::Switch {
            key: key.to_owned(),
            source,
        });
    }
    Ok(true)
}

fn read_switch(key: &str) -> Result<String, ForwardingError> {
    fs::read_to_string(key)
        .map(|value| value.trim().to_owned())
        .map_err(|source| ForwardingError::Switch {
            key: key.to_owned(),
            source,
        })
}

fn keep_router_advertisements(forwarding: &mut Forwarding) -> Result<(), ForwardingError> {
    let Ok(entries) = fs::read_dir(IPV6_CONF) else {
        return Ok(());
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if matches!(name.to_str(), Some("all" | "default" | "lo")) {
            continue;
        }
        let key = Path::new(IPV6_CONF).join(&name).join("accept_ra");
        let key = key.to_string_lossy().into_owned();
        let Ok(previous) = read_switch(&key) else {
            continue;
        };
        if previous != "1" {
            continue;
        }
        forwarding.record(Undo::Sysctl {
            key: key.clone(),
            previous,
        })?;
        if let Err(source) = fs::write(&key, "2\n") {
            forwarding.unrecord()?;
            return Err(ForwardingError::Switch { key, source });
        }
    }
    Ok(())
}

/// What both backends install.
struct Rules<'a> {
    tunnel: String,
    config: &'a ForwardingConfig,
    turned_on: Families,
}

/// The nftables table of `tunnel`: interface names may hold characters
/// identifiers may not.
fn table_name(tunnel: &str) -> String {
    let name: String = tunnel
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '_' })
        .collect();
    format!("istmo_fwd_{name}")
}

fn prefix_set(prefixes: impl Iterator<Item = IpPrefix>) -> String {
    let items: Vec<String> = prefixes.map(|prefix| prefix.to_string()).collect();
    format!("{{ {} }}", items.join(", "))
}

/// The table, defined from scratch (an older one is replaced).
fn nft_script(name: &str, rules: &Rules<'_>) -> String {
    let tun = rules.tunnel.replace('"', "");
    let config = rules.config;
    let mut text =
        format!("table inet {name} {{}}\ndelete table inet {name}\ntable inet {name} {{\n");
    let families = [
        (false, "ip", "ipv4_addr", "4"),
        (true, "ip6", "ipv6_addr", "6"),
    ];
    if config.flow_cap().is_some() {
        for (ipv6, _, kind, suffix) in families {
            if config.uses(ipv6) {
                let _ = writeln!(
                    text,
                    "  set flows{suffix} {{ type {kind}; size 65535; flags dynamic; }}"
                );
            }
        }
    }
    text.push_str(
        "  chain nat_out {\n    type nat hook postrouting priority srcnat; policy accept;\n",
    );
    for (ipv6, family, _, _) in families {
        if config.uses(ipv6) {
            let _ = writeln!(
                text,
                "    iifname \"{tun}\" {family} saddr {} oifname != \"{tun}\" masquerade",
                prefix_set(config.sources_of(ipv6))
            );
        }
    }
    text.push_str(
        "  }\n  chain forward_in {\n    type filter hook forward priority filter; policy accept;\n",
    );
    if let Some(cap) = config.flow_cap() {
        for (ipv6, family, _, suffix) in families {
            if config.uses(ipv6) {
                let _ = writeln!(
                    text,
                    "    iifname \"{tun}\" ct state new add @flows{suffix} {{ {family} saddr ct count over {cap} }} drop"
                );
            }
        }
    }
    let _ = writeln!(
        text,
        "    oifname \"{tun}\" ct state established,related accept\n    oifname \"{tun}\" drop"
    );
    for (on, nfproto) in [(rules.turned_on.v4, "ipv4"), (rules.turned_on.v6, "ipv6")] {
        if on {
            let _ = writeln!(
                text,
                "    meta nfproto {nfproto} iifname != \"{tun}\" oifname != \"{tun}\" drop"
            );
        }
    }
    let _ = writeln!(text, "    iifname \"{tun}\" accept\n  }}");
    if !config.allows_host_access() {
        let _ = writeln!(
            text,
            "  chain host_in {{\n    type filter hook input priority filter; policy accept;\n    iifname \"{tun}\" fib daddr . iif type != {{ local, broadcast, multicast }} drop\n  }}"
        );
    }
    text.push_str("}\n");
    text
}

fn apply_nft(forwarding: &mut Forwarding, rules: &Rules<'_>) -> Result<(), ForwardingError> {
    let nft = find_tool("nft").ok_or(ForwardingError::NoBackend)?;
    let name = table_name(&rules.tunnel);
    let script = nft_script(&name, rules);
    forwarding.record(Undo::NftTable { name })?;
    if let Err(error) = run(
        "load the table",
        &nft.to_string_lossy(),
        &["-f", "-"],
        Some(&script),
    ) {
        forwarding.unrecord()?;
        return Err(error);
    }
    Ok(())
}

/// One iptables rule: which binary, table and chain.
struct XRule {
    ipv6: bool,
    table: &'static str,
    chain: &'static str,
    rule: Vec<String>,
}

fn iptables_rules(rules: &Rules<'_>) -> Vec<XRule> {
    let tun = rules.tunnel.as_str();
    let config = rules.config;
    let words = |text: &str| text.split(' ').map(str::to_owned).collect::<Vec<_>>();
    let mut out = Vec::new();
    for ipv6 in [false, true] {
        if !config.uses(ipv6) {
            continue;
        }
        for source in config.sources_of(ipv6) {
            out.push(XRule {
                ipv6,
                table: "nat",
                chain: "POSTROUTING",
                rule: words(&format!("-s {source} ! -o {tun} -j MASQUERADE")),
            });
        }
        // Inserted at the top in this order, so they run in this order.
        let mut forward = Vec::new();
        if let Some(cap) = config.flow_cap() {
            let mask = if ipv6 { 128 } else { 32 };
            forward.push(format!(
                "-i {tun} -m conntrack --ctstate NEW -m connlimit --connlimit-above {cap} --connlimit-mask {mask} -j DROP"
            ));
        }
        forward.push(format!(
            "-o {tun} -m conntrack --ctstate RELATED,ESTABLISHED -j ACCEPT"
        ));
        forward.push(format!("-o {tun} -j DROP"));
        let turned_on = if ipv6 {
            rules.turned_on.v6
        } else {
            rules.turned_on.v4
        };
        if turned_on {
            forward.push(format!("! -i {tun} ! -o {tun} -j DROP"));
        }
        forward.push(format!("-i {tun} -j ACCEPT"));
        out.extend(forward.iter().map(|rule| XRule {
            ipv6,
            table: "filter",
            chain: "FORWARD",
            rule: words(rule),
        }));
        if !config.allows_host_access() {
            out.push(XRule {
                ipv6,
                table: "filter",
                chain: "INPUT",
                rule: words(&format!(
                    "-i {tun} -m addrtype ! --dst-type LOCAL --limit-iface-in -j DROP"
                )),
            });
        }
    }
    out
}

fn apply_iptables(forwarding: &mut Forwarding, rules: &Rules<'_>) -> Result<(), ForwardingError> {
    let v4 = find_tool("iptables");
    let v6 = find_tool("ip6tables");
    let mut position: std::collections::HashMap<(bool, &str, &str), usize> =
        std::collections::HashMap::new();
    for rule in iptables_rules(rules) {
        let binary = if rule.ipv6 { &v6 } else { &v4 }
            .as_ref()
            .ok_or(ForwardingError::NoBackend)?
            .to_string_lossy()
            .into_owned();
        let slot = position
            .entry((rule.ipv6, rule.table, rule.chain))
            .or_insert(0);
        *slot += 1;
        let at = slot.to_string();
        forwarding.record(Undo::Iptables {
            binary: binary.clone(),
            table: rule.table.to_owned(),
            chain: rule.chain.to_owned(),
            rule: rule.rule.clone(),
        })?;
        let mut args = vec!["-w", "-t", rule.table, "-I", rule.chain, at.as_str()];
        args.extend(rule.rule.iter().map(String::as_str));
        if let Err(error) = run("insert a rule", &binary, &args, None) {
            forwarding.unrecord()?;
            return Err(error);
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::num::NonZeroU32;

    use super::*;

    fn config() -> ForwardingConfig {
        ForwardingConfig::default()
            .source("100.64.0.0/10".parse().unwrap())
            .source("fd00::/8".parse().unwrap())
            .max_flows_per_source(NonZeroU32::new(100).unwrap())
    }

    #[test]
    fn nft_script_guards_the_tunnel() {
        let config = config();
        let rules = Rules {
            tunnel: "acq0".to_owned(),
            config: &config,
            turned_on: Families {
                v4: true,
                v6: false,
            },
        };
        let script = nft_script("istmo_fwd_acq0", &rules);
        assert!(
            script.starts_with("table inet istmo_fwd_acq0 {}\ndelete table inet istmo_fwd_acq0\n")
        );
        assert!(script.contains(
            "iifname \"acq0\" ip saddr { 100.64.0.0/10 } oifname != \"acq0\" masquerade"
        ));
        assert!(script.contains("ip6 saddr { fd00::/8 }"));
        assert!(script.contains("add @flows4 { ip saddr ct count over 100 } drop"));
        assert!(script.contains("meta nfproto ipv4 iifname != \"acq0\" oifname != \"acq0\" drop"));
        assert!(!script.contains("meta nfproto ipv6"));
        assert!(script.contains("fib daddr . iif type"));
        let open = ForwardingConfig::default()
            .source("100.64.0.0/10".parse().unwrap())
            .host_access(true);
        let rules = Rules {
            tunnel: "acq0".to_owned(),
            config: &open,
            turned_on: Families::default(),
        };
        let script = nft_script("t", &rules);
        assert!(!script.contains("host_in") && !script.contains("flows4"));
        assert!(!script.contains("ip6"));
    }

    #[test]
    fn iptables_rules_follow_the_same_order() {
        let config = config();
        let rules = Rules {
            tunnel: "acq0".to_owned(),
            config: &config,
            turned_on: Families { v4: true, v6: true },
        };
        let rules = iptables_rules(&rules);
        let forward: Vec<String> = rules
            .iter()
            .filter(|rule| !rule.ipv6 && rule.chain == "FORWARD")
            .map(|rule| rule.rule.join(" "))
            .collect();
        assert_eq!(forward.len(), 5);
        assert!(forward[0].contains("--connlimit-above 100 --connlimit-mask 32"));
        assert!(forward[2].ends_with("-o acq0 -j DROP"));
        assert_eq!(forward[4], "-i acq0 -j ACCEPT");
        assert!(rules.iter().any(|rule| rule.ipv6
            && rule.table == "nat"
            && rule.rule.join(" ") == "-s fd00::/8 ! -o acq0 -j MASQUERADE"));
        assert_eq!(table_name("acq-0.x"), "istmo_fwd_acq_0_x");
    }
}
