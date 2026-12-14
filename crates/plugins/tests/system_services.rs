//! The desktop system-services host, read-only: a bad name is refused
//! before any tool runs, and a missing service reads as not installed.

#![cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]

use istmo_core::{IstmoError, Runtime, codec};
use istmo_plugins::{
    DesktopSystemServices, SystemServiceError, SystemServiceStatus, SystemServicesClient,
    SystemServicesHost,
};

fn client() -> SystemServicesClient {
    let rt = Runtime::mock()
        .host(SystemServicesHost::new(DesktopSystemServices))
        .runtime;
    SystemServicesClient::from_runtime(&rt).expect("declared")
}

fn domain(err: IstmoError) -> SystemServiceError {
    match err {
        IstmoError::PluginError { bytes } => {
            codec::decode::<SystemServiceError>(&bytes)
                .expect("typed error")
                .0
        }
        other => panic!("expected a domain error, got {other:?}"),
    }
}

#[test]
fn refuses_names_that_are_not_service_names() {
    let client = client();
    for name in ["--now", "../x", "a b", ""] {
        let err = pollster::block_on(client.stop(name.to_owned())).unwrap_err();
        assert_eq!(
            domain(err),
            SystemServiceError::InvalidName(name.to_owned())
        );
    }
}

#[test]
fn missing_service_is_not_installed() {
    let client = client();
    let name = "istmo-system-services-test-missing";
    match pollster::block_on(client.status(name.to_owned())) {
        Ok(status) => assert_eq!(status, SystemServiceStatus::NOT_INSTALLED),
        // No systemd as PID 1 (a container): nothing to ask.
        Err(err) => assert_eq!(domain(err), SystemServiceError::Unsupported),
    }
    match pollster::block_on(client.start(name.to_owned())) {
        Err(err) => assert!(
            matches!(
                domain(err),
                SystemServiceError::NotInstalled(_) | SystemServiceError::Unsupported
            ),
            "start of a missing service"
        ),
        Ok(()) => panic!("started a service that does not exist"),
    }
}
