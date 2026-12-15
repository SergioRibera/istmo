//! macOS: the `net.inet*.forwarding` sysctls and a `pf` anchor under
//! `com.apple/`, which the stock `/etc/pf.conf` evaluates
//! (`nat-anchor "com.apple/*"`, `anchor "com.apple/*"`). `pf` is enabled
//! with a reference (`pfctl -E`) released on revert, so a `pf` someone
//! else enabled stays enabled. NAT leaves through the interface of each
//! family's default route at apply time.

use std::fmt::Write as _;

use super::{
    Forwarding, ForwardingBackend, ForwardingConfig, ForwardingError, Undo, find_tool, run,
};
use crate::desktop::Gateway;

const IPV4_FORWARD: &str = "net.inet.ip.forwarding";
const IPV6_FORWARD: &str = "net.inet6.ip6.forwarding";

#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as Linux, where detection can fail"
)]
pub(super) const fn detect() -> Result<ForwardingBackend, ForwardingError> {
    Ok(ForwardingBackend::Pf)
}

fn tool(name: &str) -> Result<String, ForwardingError> {
    find_tool(name)
        .map(|path| path.to_string_lossy().into_owned())
        .ok_or(ForwardingError::NoBackend)
}

pub(super) async fn apply(
    forwarding: &mut Forwarding,
    config: &ForwardingConfig,
) -> Result<(), ForwardingError> {
    if forwarding.backend != ForwardingBackend::Pf {
        return Err(ForwardingError::Unsupported("this backend"));
    }
    let sysctl = tool("sysctl")?;
    let pfctl = tool("pfctl")?;
    let tun = forwarding.tunnel.name().to_owned();
    let mut rules = String::new();
    for (ipv6, family, key) in [(false, "inet", IPV4_FORWARD), (true, "inet6", IPV6_FORWARD)] {
        if !config.uses(ipv6) {
            continue;
        }
        let gateway = Gateway::find(ipv6, Some(&forwarding.tunnel))
            .await
            .map_err(|error| ForwardingError::Refused {
                op: "read the default route",
                program: "route".to_owned(),
                detail: error.to_string(),
            })?;
        let Some(gateway) = gateway else {
            tracing::warn!(family, "no default route; that family is not forwarded");
            continue;
        };
        let (previous, _) = run("read forwarding", &sysctl, &["-n", key], None)?;
        let previous = previous.trim().to_owned();
        if previous != "1" {
            forwarding.record(Undo::Sysctl {
                key: key.to_owned(),
                previous,
            })?;
            if let Err(error) = run(
                "turn forwarding on",
                &sysctl,
                &["-w", &format!("{key}=1")],
                None,
            ) {
                forwarding.unrecord()?;
                return Err(error);
            }
        }
        let egress = gateway.interface().name();
        let sources: Vec<String> = config.sources_of(ipv6).map(|p| p.to_string()).collect();
        let _ = writeln!(
            rules,
            "nat on {egress} {family} from {{ {} }} to any -> ({egress})",
            sources.join(", ")
        );
    }
    if !config.allows_host_access() {
        let _ = writeln!(
            rules,
            "pass in quick on {tun} from any to ({tun})\nblock drop in quick on {tun} from any to (self)"
        );
    }
    let anchor = format!("com.apple/istmo.{tun}");
    forwarding.record(Undo::PfAnchor {
        anchor: anchor.clone(),
    })?;
    if let Err(error) = run(
        "load the pf anchor",
        &pfctl,
        &["-a", &anchor, "-f", "-"],
        Some(&rules),
    ) {
        forwarding.unrecord()?;
        return Err(error);
    }
    let (out, err) = run("enable pf", &pfctl, &["-E"], None)?;
    if let Some(token) = format!("{out}\n{err}")
        .lines()
        .find_map(|line| line.trim().strip_prefix("Token :"))
    {
        forwarding.record(Undo::PfToken {
            token: token.trim().to_owned(),
        })?;
    }
    Ok(())
}

pub(super) fn undo(undo: &Undo) -> Result<(), ForwardingError> {
    match undo {
        Undo::Sysctl { key, previous } if key.starts_with("net.") => run(
            "restore forwarding",
            &tool("sysctl")?,
            &["-w", &format!("{key}={previous}")],
            None,
        )
        .map(drop),
        Undo::PfAnchor { anchor } => run(
            "flush the pf anchor",
            &tool("pfctl")?,
            &["-a", anchor, "-F", "all"],
            None,
        )
        .map(drop),
        Undo::PfToken { token } => {
            // A token pf no longer knows (a reboot) is nothing to release.
            let _ = run("release pf", &tool("pfctl")?, &["-X", token], None);
            Ok(())
        }
        Undo::Sysctl { .. }
        | Undo::NftTable { .. }
        | Undo::Iptables { .. }
        | Undo::WinNat { .. }
        | Undo::WinForwarding { .. } => Ok(()),
    }
}
