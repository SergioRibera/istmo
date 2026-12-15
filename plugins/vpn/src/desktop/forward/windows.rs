//! Windows: forwarding per interface (`Set-NetIPInterface -Forwarding`)
//! on the tunnel and the default route's interface, and a `WinNAT`
//! (`New-NetNat`) for the first IPv4 source prefix. `WinNAT` has no IPv6 and
//! one internal prefix per NAT; the connection cap and the host guard are
//! not enforced (Windows Firewall rules are the host's to manage).

use super::{Forwarding, ForwardingBackend, ForwardingConfig, ForwardingError, Undo, run};
use crate::desktop::Gateway;

const POWERSHELL: &str = "powershell.exe";

#[expect(
    clippy::unnecessary_wraps,
    reason = "the same signature as Linux, where detection can fail"
)]
pub(super) const fn detect() -> Result<ForwardingBackend, ForwardingError> {
    Ok(ForwardingBackend::WinNat)
}

fn powershell(op: &'static str, script: &str) -> Result<String, ForwardingError> {
    run(
        op,
        POWERSHELL,
        &["-NoProfile", "-NonInteractive", "-Command", script],
        None,
    )
    .map(|(out, _)| out)
}

/// The NAT's name: the tunnel's alias, restricted to safe characters
/// (it is interpolated into a PowerShell command).
fn nat_name(tunnel: &str) -> String {
    let name: String = tunnel
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect();
    format!("istmo-{name}")
}

fn enable_forwarding(
    forwarding: &mut Forwarding,
    index: u32,
    family: u8,
) -> Result<(), ForwardingError> {
    let family_name = if family == 6 { "IPv6" } else { "IPv4" };
    let state = powershell(
        "read forwarding",
        &format!(
            "(Get-NetIPInterface -InterfaceIndex {index} -AddressFamily {family_name}).Forwarding"
        ),
    )?;
    if state.trim().eq_ignore_ascii_case("Enabled") {
        return Ok(());
    }
    forwarding.record(Undo::WinForwarding { index, family })?;
    if let Err(error) = powershell(
        "turn forwarding on",
        &format!(
            "Set-NetIPInterface -InterfaceIndex {index} -AddressFamily {family_name} -Forwarding Enabled"
        ),
    ) {
        forwarding.unrecord()?;
        return Err(error);
    }
    Ok(())
}

pub(super) async fn apply(
    forwarding: &mut Forwarding,
    config: &ForwardingConfig,
) -> Result<(), ForwardingError> {
    if forwarding.backend != ForwardingBackend::WinNat {
        return Err(ForwardingError::Unsupported("this backend"));
    }
    let Some(source) = config.sources_of(false).next() else {
        return Err(ForwardingError::Unsupported("IPv6 NAT"));
    };
    if config.uses(true) {
        tracing::warn!("WinNAT has no IPv6: only IPv4 is forwarded");
    }
    let gateway = Gateway::find(false, Some(&forwarding.tunnel))
        .await
        .map_err(|error| ForwardingError::Refused {
            op: "read the default route",
            program: "IP Helper".to_owned(),
            detail: error.to_string(),
        })?;
    let tunnel = forwarding.tunnel.index();
    enable_forwarding(forwarding, tunnel, 4)?;
    if let Some(gateway) = gateway {
        enable_forwarding(forwarding, gateway.interface().index(), 4)?;
    }
    let name = nat_name(forwarding.tunnel.name());
    forwarding.record(Undo::WinNat { name: name.clone() })?;
    let script = format!(
        "Get-NetNat -Name '{name}' -ErrorAction SilentlyContinue | Remove-NetNat -Confirm:$false; \
         New-NetNat -Name '{name}' -InternalIPInterfaceAddressPrefix '{source}' | Out-Null"
    );
    if let Err(error) = powershell("create the NAT", &script) {
        forwarding.unrecord()?;
        return Err(error);
    }
    Ok(())
}

pub(super) fn undo(undo: &Undo) -> Result<(), ForwardingError> {
    match undo {
        Undo::WinNat { name } => powershell(
            "remove the NAT",
            &format!(
                "Get-NetNat -Name '{}' -ErrorAction SilentlyContinue | Remove-NetNat -Confirm:$false",
                nat_name(name.trim_start_matches("istmo-"))
            ),
        )
        .map(drop),
        Undo::WinForwarding { index, family } => {
            let family_name = if *family == 6 { "IPv6" } else { "IPv4" };
            // An interface that went away took its setting with it.
            let _ = powershell(
                "restore forwarding",
                &format!(
                    "Set-NetIPInterface -InterfaceIndex {index} -AddressFamily {family_name} -Forwarding Disabled"
                ),
            );
            Ok(())
        }
        Undo::Sysctl { .. }
        | Undo::NftTable { .. }
        | Undo::Iptables { .. }
        | Undo::PfAnchor { .. }
        | Undo::PfToken { .. } => Ok(()),
    }
}
