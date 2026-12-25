//! Whether nftables or iptables rules make a firewall: incoming traffic
//! that no rule accepts is refused.
//!
//! A rule refusing one address or port is not one (fail2ban, a VPN's
//! anti-spoofing rule). What counts is what happens to a packet nothing
//! matched: an unconditional `drop` or `reject`, met directly or through
//! unconditional jumps to other chains, or else the chain's policy.

use std::collections::HashMap;

/// Jumps followed at most; the kernel allows 16.
const MAX_DEPTH: usize = 16;

/// What a rule does with a packet no condition singled out.
#[derive(Debug, Clone, PartialEq, Eq)]
enum Step {
    Accept,
    Refuse,
    Jump(String),
    Goto(String),
    Return,
}

#[derive(Debug, Default)]
struct Chain {
    /// Sees incoming traffic for this computer.
    input: bool,
    refuses_by_default: bool,
    steps: Vec<Step>,
}

/// The chains of one table.
type Table = HashMap<String, Chain>;

/// What became of a packet at the end of a chain; `None` goes on where
/// the chain was called from.
fn follow(table: &Table, chain: &str, depth: usize) -> Option<bool> {
    if depth > MAX_DEPTH {
        return None;
    }
    for step in &table.get(chain)?.steps {
        match step {
            Step::Accept => return Some(false),
            Step::Refuse => return Some(true),
            Step::Return => return None,
            Step::Goto(target) => return follow(table, target, depth + 1),
            Step::Jump(target) => {
                if let Some(refused) = follow(table, target, depth + 1) {
                    return Some(refused);
                }
            }
        }
    }
    None
}

fn refuses_input(table: &Table) -> bool {
    table.iter().any(|(name, chain)| {
        chain.input && follow(table, name, 0).unwrap_or(chain.refuses_by_default)
    })
}

/// Reads `nft list ruleset`.
pub(super) fn nft(ruleset: &str) -> bool {
    let mut tables: Vec<Table> = Vec::new();
    let mut chain: Option<String> = None;
    let mut ip = false;
    for line in ruleset.lines().map(str::trim) {
        let words = words(line);
        match words.as_slice() {
            ["table", family, ..] => {
                // Bridges and devices do not see what reaches the computer.
                ip = matches!(*family, "ip" | "ip6" | "inet");
                tables.push(Table::new());
                chain = None;
            }
            ["chain", name, ..] => {
                chain = Some((*name).to_owned());
                if let Some(table) = tables.last_mut() {
                    table.entry((*name).to_owned()).or_default();
                }
            }
            ["}"] => chain = None,
            words => {
                let (Some(table), Some(name)) = (tables.last_mut(), &chain) else {
                    continue;
                };
                let entry = table.entry(name.clone()).or_default();
                if let ["type", "filter", "hook", hook, ..] = words {
                    entry.input = ip && *hook == "input";
                    entry.refuses_by_default = line.contains("policy drop");
                } else if let Some(step) = nft_step(words) {
                    entry.steps.push(step);
                }
            }
        }
    }
    tables.iter().any(refuses_input)
}

/// The step of a rule without conditions; `None` for the others, which
/// single out some traffic.
fn nft_step(mut words: &[&str]) -> Option<Step> {
    loop {
        words = match words {
            ["counter", "packets", _, "bytes", _, rest @ ..]
            | ["counter", "name", _, rest @ ..]
            | ["comment", _, rest @ ..]
            | ["counter", rest @ ..] => rest,
            // `log` has its own options, all of them name and value.
            ["log", rest @ ..] => {
                let mut rest = rest;
                while let [
                    "prefix" | "level" | "group" | "snaplen" | "queue-threshold" | "flags",
                    _,
                    after @ ..,
                ] = rest
                {
                    rest = after;
                }
                rest
            }
            _ => break,
        };
    }
    match words {
        ["accept", ..] => Some(Step::Accept),
        ["drop" | "reject", ..] => Some(Step::Refuse),
        ["return", ..] => Some(Step::Return),
        ["jump", chain, ..] => Some(Step::Jump((*chain).to_owned())),
        ["goto", chain, ..] => Some(Step::Goto((*chain).to_owned())),
        _ => None,
    }
}

/// Reads `iptables -S`.
pub(super) fn iptables(rules: &str) -> bool {
    let mut table = Table::new();
    for line in rules.lines() {
        match words(line.trim()).as_slice() {
            ["-P", name, policy, ..] => {
                let chain = table.entry((*name).to_owned()).or_default();
                chain.input = *name == "INPUT";
                chain.refuses_by_default = *policy == "DROP";
            }
            ["-A", name, rule @ ..] => {
                if let Some(step) = iptables_step(rule) {
                    table
                        .entry((*name).to_owned())
                        .or_default()
                        .steps
                        .push(step);
                }
            }
            _ => {}
        }
    }
    refuses_input(&table)
}

fn iptables_step(mut rule: &[&str]) -> Option<Step> {
    while let ["-m", "comment", "--comment", _, rest @ ..] = rule {
        rule = rest;
    }
    match rule {
        ["-j", "ACCEPT", ..] => Some(Step::Accept),
        ["-j", "DROP" | "REJECT", ..] => Some(Step::Refuse),
        ["-j", "RETURN", ..] => Some(Step::Return),
        // An extension (`LOG`, `NFLOG`) is not a chain: following it finds
        // nothing and goes on.
        ["-j", chain, ..] => Some(Step::Jump((*chain).to_owned())),
        ["-g", chain, ..] => Some(Step::Goto((*chain).to_owned())),
        _ => None,
    }
}

/// The words of a line, a quoted text being one.
fn words(line: &str) -> Vec<&str> {
    let mut words = Vec::new();
    let mut rest = line.trim_start();
    while !rest.is_empty() {
        let end = rest.strip_prefix('"').map_or_else(
            || rest.find(char::is_whitespace).unwrap_or(rest.len()),
            |quoted| quoted.find('"').map_or(rest.len(), |end| end + 2),
        );
        let (word, after) = rest.split_at(end);
        words.push(word);
        rest = after.trim_start();
    }
    words
}

#[cfg(test)]
mod tests {
    use super::*;

    /// NixOS's default firewall through iptables-nft.
    const NIXOS: &str = r#"
table ip filter {
	chain nixos-fw-accept {
		counter packets 1 bytes 2 accept
	}
	chain nixos-fw-refuse {
		counter packets 0 bytes 0 drop
	}
	chain nixos-fw-log-refuse {
		tcp flags & (fin | syn | rst | ack) == syn counter packets 0 bytes 0 log prefix "refused connection: " level info
		meta pkttype != unicast counter packets 0 bytes 0 jump nixos-fw-refuse
		counter packets 0 bytes 0 jump nixos-fw-refuse
	}
	chain nixos-fw {
		iifname "lo" counter packets 0 bytes 0 jump nixos-fw-accept
		ct state related,established counter packets 0 bytes 0 jump nixos-fw-accept
		udp dport 5353 counter packets 0 bytes 0 jump nixos-fw-accept
		counter packets 0 bytes 0 jump nixos-fw-log-refuse
	}
	chain INPUT {
		type filter hook input priority filter; policy accept;
		counter packets 0 bytes 0 jump nixos-fw
	}
}
"#;

    #[test]
    fn chains_reached_by_unconditional_jumps_count() {
        assert!(nft(NIXOS));
    }

    #[test]
    fn firewalld_and_a_drop_policy_are_firewalls() {
        assert!(nft(r#"
table inet firewalld {
	chain filter_INPUT {
		type filter hook input priority filter + 10; policy accept;
		ct state { established, related } accept
		iifname "lo" accept
		ct state invalid drop
		jump filter_INPUT_ZONES
		reject with icmpx admin-prohibited
	}
	chain filter_INPUT_ZONES {
		goto filter_IN_public
	}
	chain filter_IN_public {
		tcp dport 22 accept
	}
}"#));
        assert!(nft(
            "table inet filter {\n chain input {\n type filter hook input priority 0; policy drop;\n ct state established accept\n }\n}"
        ));
    }

    #[test]
    fn refusing_some_traffic_is_not_a_firewall() {
        // Tailscale's anti-spoofing rule and fail2ban's bans.
        assert!(!nft(r#"
table ip filter {
	chain ts-input {
		iifname != "tailscale0" ip saddr 100.64.0.0/10 counter packets 0 bytes 0 drop
	}
	chain INPUT {
		type filter hook input priority filter; policy accept;
		counter packets 0 bytes 0 jump ts-input
		ip saddr @banned drop
	}
}"#));
        assert!(!nft(""));
    }

    #[test]
    fn other_hooks_families_and_an_accept_before_do_not_count() {
        assert!(!nft(
            "table ip t {\n chain f {\n type filter hook forward priority 0; policy drop;\n }\n}"
        ));
        assert!(!nft(
            "table bridge t {\n chain f {\n type filter hook input priority 0; policy drop;\n }\n}"
        ));
        assert!(!nft(
            "table ip t {\n chain f {\n type filter hook input priority 0; policy drop;\n accept\n }\n}"
        ));
    }

    #[test]
    fn chains_that_call_each_other_end() {
        assert!(!nft(
            "table ip t {\n chain a {\n type filter hook input priority 0; policy accept;\n jump b\n }\n chain b {\n jump a\n }\n}"
        ));
    }

    #[test]
    fn iptables_rules_read_alike() {
        assert!(iptables(
            "-P INPUT ACCEPT\n-N nixos-fw\n-N nixos-fw-refuse\n-A INPUT -j nixos-fw\n\
             -A nixos-fw -i lo -j ACCEPT\n-A nixos-fw -j LOG --log-prefix \"a b\"\n\
             -A nixos-fw -j nixos-fw-refuse\n-A nixos-fw-refuse -j DROP\n"
        ));
        assert!(iptables("-P INPUT DROP\n-A INPUT -i lo -j ACCEPT\n"));
        assert!(iptables(
            "-P INPUT ACCEPT\n-A INPUT -m comment --comment \"the rest\" -j REJECT --reject-with icmp-port-unreachable\n"
        ));
        assert!(!iptables(
            "-P INPUT ACCEPT\n-P FORWARD DROP\n-A INPUT -s 192.0.2.7/32 -j DROP\n"
        ));
    }
}
