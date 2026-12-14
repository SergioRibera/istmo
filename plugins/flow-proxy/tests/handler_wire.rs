//! The extension process in one Rust runtime: the provider's calls are
//! made with the bytes the Swift `IstmoProxyHandler` writes, and a
//! `FlowHandler` behind `FlowBridge` answers them. Pins the hand-encoded
//! wire contract of `istmo.flow_proxy.handler`.

#![cfg(unix)]
#![expect(
    unsafe_code,
    reason = "the test adopts the native end of the pair, as Swift does"
)]

use std::io::{Read, Write};
use std::os::fd::FromRawFd;
use std::os::unix::net::UnixStream;
use std::sync::{Arc, Mutex};

use istmo_core::{IstmoError, Runtime};
use istmo_flow_proxy::{
    Flow, FlowBridge, FlowEndpoint, FlowHandler, FlowInfo, FlowTransport, PROXY_HANDLER_PLUGIN_ID,
    ProxyError, ProxyHandlerHost, ProxyKind, StopReason,
};

type Starts = Vec<(ProxyKind, Vec<u8>)>;

#[derive(Debug, Clone, Default)]
struct Echo {
    started: Arc<Mutex<Starts>>,
    stopped: Arc<Mutex<Vec<(ProxyKind, StopReason)>>>,
}

impl FlowHandler for Echo {
    async fn start(&self, kind: ProxyKind, options: Vec<u8>) -> Result<(), ProxyError> {
        if options == b"fail" {
            return Err(ProxyError::Failed("refused".into()));
        }
        self.started.lock().unwrap().push((kind, options));
        Ok(())
    }

    async fn stop(&self, kind: ProxyKind, reason: StopReason) {
        self.stopped.lock().unwrap().push((kind, reason));
    }

    fn flow(&self, flow: Flow) -> Result<(), ProxyError> {
        let Flow::Tcp(mut tcp) = flow else {
            return Err(ProxyError::Failed("tcp only".into()));
        };
        std::thread::spawn(move || {
            let mut request = Vec::new();
            tcp.read_to_end(&mut request).unwrap();
            tcp.write_all(&request).unwrap();
            tcp.shutdown().unwrap();
        });
        Ok(())
    }
}

fn build() -> (Arc<Runtime>, Echo) {
    let echo = Echo::default();
    let init = Runtime::mock()
        .host(ProxyHandlerHost::new(FlowBridge::new(echo.clone())))
        .finish();
    (init.runtime, echo)
}

fn call(rt: &Arc<Runtime>, method: &str, payload: Vec<u8>) -> Result<Vec<u8>, IstmoError> {
    let handle = rt
        .call(PROXY_HANDLER_PLUGIN_ID, None, method, payload)
        .expect("call submitted");
    pollster::block_on(handle)
        .expect("call answered")
        .map_err(|bytes| IstmoError::PluginError { bytes })
}

fn frame(body: &[u8]) -> Vec<u8> {
    let mut out = u32::try_from(body.len()).unwrap().to_be_bytes().to_vec();
    out.extend_from_slice(body);
    out
}

#[test]
fn start_and_stop_decode_the_native_bytes() {
    let (rt, echo) = build();
    // start(kind: ProxyKind::Dns = 1, options: [7, 8]).
    call(&rt, "start", vec![1, 2, 7, 8]).expect("start");
    assert_eq!(
        *echo.started.lock().unwrap(),
        vec![(ProxyKind::Dns, vec![7, 8])]
    );
    // A refused start comes back as the encoded ProxyError.
    let err = call(&rt, "start", [vec![0, 4], b"fail".to_vec()].concat()).unwrap_err();
    assert_eq!(
        ProxyError::try_from_istmo(err).unwrap(),
        ProxyError::Failed("refused".into())
    );
    // stop(kind: App = 0, reason: Revoked = 1).
    call(&rt, "stop", vec![0, 1]).expect("stop");
    assert_eq!(
        *echo.stopped.lock().unwrap(),
        vec![(ProxyKind::App, StopReason::Revoked)]
    );
}

#[test]
fn open_flow_hands_back_a_framed_socket() {
    let (rt, _echo) = build();
    let info = FlowInfo {
        kind: ProxyKind::App,
        transport: FlowTransport::Tcp,
        remote: Some(FlowEndpoint::new("example.com", 443)),
        remote_hostname: Some("example.com".into()),
        source_app: Some("com.example.browser".into()),
    };
    let reply = call(&rt, "open_flow", istmo_core::codec::encode(&info).unwrap()).expect("open");
    let (fd, _) = istmo_core::codec::decode::<i32>(&reply).unwrap();
    // SAFETY: `open_flow` gave up this descriptor; the test owns it now,
    // as the Swift pump does.
    let mut native = unsafe { UnixStream::from_raw_fd(fd) };
    native.write_all(&frame(b"ping")).unwrap();
    native.write_all(&frame(b"")).unwrap();
    let mut echoed = Vec::new();
    native.read_to_end(&mut echoed).unwrap();
    assert_eq!(echoed, [frame(b"ping"), frame(b"")].concat());
}

#[test]
fn a_refused_flow_returns_the_handler_error() {
    let (rt, _echo) = build();
    let info = FlowInfo {
        kind: ProxyKind::Dns,
        transport: FlowTransport::Udp,
        remote: None,
        remote_hostname: None,
        source_app: None,
    };
    let err = call(&rt, "open_flow", istmo_core::codec::encode(&info).unwrap()).unwrap_err();
    assert_eq!(
        ProxyError::try_from_istmo(err).unwrap(),
        ProxyError::Failed("tcp only".into())
    );
}
