//! Every desktop runtime answers `istmo.service_control` without the app
//! registering anything: services by name through the system's service
//! manager (read-only here), and no hosted service for the self-oriented
//! calls.

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use std::sync::Arc;

use istmo_core::{IstmoError, Runtime, codec};
use istmo_plugins::{
    DesktopServiceControl, ServiceControlClient, ServiceControlError, ServiceControlHost,
    ServiceStatus, UnavailableServiceControl,
};

fn domain(err: IstmoError) -> ServiceControlError {
    match err {
        IstmoError::PluginError { bytes } => {
            codec::decode::<ServiceControlError>(&bytes)
                .expect("typed error")
                .0
        }
        other => panic!("expected a domain error, got {other:?}"),
    }
}

/// A runtime the app registered nothing on, with declarations enforced.
fn bare() -> Arc<Runtime> {
    Runtime::mock().finish().runtime
}

#[test]
fn registered_on_every_runtime() {
    let rt = bare();
    assert!(rt.is_plugin_declared(istmo_plugins::SERVICE_CONTROL_PLUGIN_ID));
    let client = ServiceControlClient::from_runtime(&rt).expect("declared");
    for name in ["--now", "../x", "a b", ""] {
        let err = pollster::block_on(client.stop(name.to_owned())).unwrap_err();
        assert_eq!(
            domain(err),
            ServiceControlError::InvalidName(name.to_owned())
        );
    }
}

#[test]
fn missing_service_is_not_installed() {
    let client = ServiceControlClient::from_runtime(&bare()).expect("declared");
    let name = "istmo-service-control-test-missing";
    match pollster::block_on(client.status(name.to_owned())) {
        Ok(status) => assert_eq!(status, ServiceStatus::NOT_INSTALLED),
        // No systemd as PID 1 (a container): nothing to ask.
        Err(err) => assert_eq!(domain(err), ServiceControlError::Unsupported),
    }
    match pollster::block_on(client.start(name.to_owned())) {
        Err(err) => assert!(
            matches!(
                domain(err),
                ServiceControlError::NotInstalled(_) | ServiceControlError::Unsupported
            ),
            "start of a missing service"
        ),
        Ok(()) => panic!("started a service that does not exist"),
    }
}

#[test]
fn no_hosted_service_without_a_host() {
    let client = ServiceControlClient::from_runtime(&bare()).expect("declared");
    let err = pollster::block_on(client.stop_self("svc".to_owned())).unwrap_err();
    assert_eq!(
        domain(err),
        ServiceControlError::UnknownService("svc".to_owned())
    );
}

#[test]
fn an_app_host_replaces_it_and_install_restores_it() {
    let rt = Runtime::mock()
        .host(ServiceControlHost::new(UnavailableServiceControl))
        .runtime;
    let client = ServiceControlClient::from_runtime(&rt).expect("declared");
    let err = pollster::block_on(client.status("--now".to_owned())).unwrap_err();
    assert_eq!(domain(err), ServiceControlError::Unsupported);
    DesktopServiceControl::install(&rt);
    let err = pollster::block_on(client.status("--now".to_owned())).unwrap_err();
    assert_eq!(
        domain(err),
        ServiceControlError::InvalidName("--now".to_owned())
    );
}
