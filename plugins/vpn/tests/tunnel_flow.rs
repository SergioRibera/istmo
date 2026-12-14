//! The tunnel process end to end, in one Rust runtime: a scripted
//! `Tunnel` backend stands in for `IstmoVpnService` / the packet tunnel
//! provider, the native side's handler calls are made with the exact bytes
//! the Kotlin and Swift code write, and a `TunnelHandler` brings the
//! tunnel up through `TunnelClient::open`.

#![cfg(unix)]

use std::os::fd::{AsFd, AsRawFd};
use std::sync::{Arc, Mutex, OnceLock};

use istmo_core::{IstmoError, Runtime};
use istmo_vpn::{
    DnsConfig, Established, Framing, IpNet, OpenError, StartTrigger, StopReason,
    TUNNEL_HANDLER_PLUGIN_ID, Tunnel, TunnelClient, TunnelConfig, TunnelError, TunnelHandler,
    TunnelHandlerHost, TunnelHost, UnderlayKind, UnderlayPath,
};

/// What the scripted native side saw.
#[derive(Debug, Default)]
struct NativeLog {
    configs: Vec<TunnelConfig>,
    protected: Vec<i32>,
    /// Write ends of the pipes handed out as tunnel descriptors.
    peers: Vec<std::os::fd::OwnedFd>,
}

#[derive(Debug, Clone, Default)]
struct ScriptedTunnel(Arc<Mutex<NativeLog>>);

fn pipe() -> (std::os::fd::OwnedFd, std::os::fd::OwnedFd) {
    use std::os::fd::FromRawFd;
    let mut fds = [0; 2];
    // SAFETY: `pipe` writes two fresh descriptors into the array.
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    // SAFETY: both descriptors were just created and are owned here.
    unsafe {
        (
            std::os::fd::OwnedFd::from_raw_fd(fds[0]),
            std::os::fd::OwnedFd::from_raw_fd(fds[1]),
        )
    }
}

impl Tunnel for ScriptedTunnel {
    async fn establish(&self, config: TunnelConfig) -> Result<Established, TunnelError> {
        use std::os::fd::IntoRawFd;
        if config.excluded_routes().len() > 1 {
            return Err(TunnelError::Unsupported("excluded routes".into()));
        }
        let (read, write) = pipe();
        {
            let mut log = self.0.lock().unwrap();
            log.configs.push(config);
            log.peers.push(write);
        }
        // Detached, as `ParcelFileDescriptor.detachFd()` hands it over.
        Ok(Established {
            fd: Some(read.into_raw_fd()),
        })
    }

    async fn protect(&self, fd: i32) -> Result<(), TunnelError> {
        if fd < 0 {
            return Err(TunnelError::ProtectFailed);
        }
        self.0.lock().unwrap().protected.push(fd);
        Ok(())
    }

    async fn set_reasserting(&self, _reasserting: bool) -> Result<(), TunnelError> {
        Ok(())
    }

    async fn stop(&self, _error: Option<TunnelError>) -> Result<(), TunnelError> {
        Ok(())
    }

    fn underlay(&self) -> flume::Receiver<UnderlayPath> {
        let (tx, rx) = flume::unbounded();
        tx.send(UnderlayPath {
            available: true,
            kind: UnderlayKind::Wifi,
            expensive: false,
        })
        .unwrap();
        rx
    }
}

/// The app's handler: opens the tunnel, protects a socket, remembers
/// what it was told.
type Starts = Vec<(StartTrigger, Vec<u8>)>;

#[derive(Debug, Clone, Default)]
struct App {
    client: Arc<OnceLock<TunnelClient>>,
    started: Arc<Mutex<Starts>>,
    stopped: Arc<Mutex<Vec<StopReason>>>,
    device: Arc<Mutex<Option<istmo_vpn::TunDevice>>>,
}

impl TunnelHandler for App {
    async fn start(&self, trigger: StartTrigger, options: Vec<u8>) -> Result<(), TunnelError> {
        if options == b"fail" {
            return Err(TunnelError::Failed("handler refused".into()));
        }
        self.started.lock().unwrap().push((trigger, options));
        let client = self.client.get().expect("client set");
        let config = TunnelConfig::builder("acequia")
            .address("100.64.0.7/32".parse().unwrap())
            .route("100.64.0.0/10".parse().unwrap())
            .route(IpNet::default_v4())
            .dns(DnsConfig::new(["100.100.100.100".parse().unwrap()]))
            .build()
            .unwrap();
        let device = client.open(config).await.map_err(|err| match err {
            OpenError::Tunnel(err) => err,
            other => TunnelError::Failed(other.to_string()),
        })?;
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        client.protect_socket(socket.as_fd()).await?;
        *self.device.lock().unwrap() = Some(device);
        Ok(())
    }

    async fn stop(&self, reason: StopReason) {
        self.device.lock().unwrap().take();
        self.stopped.lock().unwrap().push(reason);
    }
}

fn build() -> (Arc<Runtime>, ScriptedTunnel, App) {
    let native = ScriptedTunnel::default();
    let app = App::default();
    let init = Runtime::mock()
        .expects::<TunnelClient>()
        .host(TunnelHost::new(native.clone()))
        .host(TunnelHandlerHost::new(app.clone()))
        .finish();
    let client = TunnelClient::from_runtime(&init.runtime).expect("client declared");
    app.client.set(client).expect("set once");
    (init.runtime, native, app)
}

/// `start(trigger, options)` as `IstmoVpnService` / the provider encode
/// it: the trigger codec, then `Bincode.writeBytes`.
fn start_payload(trigger: u8, options: &[u8]) -> Vec<u8> {
    let len = u8::try_from(options.len()).unwrap();
    let mut out = vec![trigger, len];
    out.extend_from_slice(options);
    out
}

/// A raw call, as the native side makes it; a domain error comes back as
/// its encoded bytes, which the native side decodes with the generated
/// `TunnelError` codec.
fn call_handler(rt: &Arc<Runtime>, method: &str, payload: Vec<u8>) -> Result<Vec<u8>, IstmoError> {
    let handle = rt
        .call(TUNNEL_HANDLER_PLUGIN_ID, None, method, payload)
        .expect("call submitted");
    pollster::block_on(handle)
        .expect("call answered")
        .map_err(|bytes| IstmoError::PluginError { bytes })
}

#[test]
fn native_start_brings_the_tunnel_up() {
    let (rt, native, app) = build();
    // StartTrigger::AlwaysOn = 1, options [7, 8].
    call_handler(&rt, "start", start_payload(1, &[7, 8])).expect("start");
    assert_eq!(
        *app.started.lock().unwrap(),
        vec![(StartTrigger::AlwaysOn, vec![7, 8])]
    );

    let log = native.0.lock().unwrap();
    assert_eq!(log.configs.len(), 1);
    assert_eq!(log.configs[0].routes().len(), 2);
    assert_eq!(log.protected.len(), 1);
    drop(log);

    let guard = app.device.lock().unwrap();
    let device = guard.as_ref().expect("device kept");
    assert!(device.is_owned());
    assert_eq!(device.framing(), Framing::RawIp);
    assert!(device.as_raw_fd() >= 0);
    drop(guard);
}

#[test]
fn native_stop_reaches_the_handler_and_closes_the_device() {
    let (rt, _native, app) = build();
    call_handler(&rt, "start", start_payload(0, &[])).expect("start");
    let raw = app.device.lock().unwrap().as_ref().unwrap().as_raw_fd();
    // StopReason::Revoked = 1.
    call_handler(&rt, "stop", vec![1]).expect("stop");
    assert_eq!(*app.stopped.lock().unwrap(), vec![StopReason::Revoked]);
    // SAFETY: `fcntl(F_GETFD)` only queries the descriptor table.
    assert_eq!(unsafe { libc::fcntl(raw, libc::F_GETFD) }, -1);
}

#[test]
fn handler_errors_decode_as_tunnel_errors() {
    let (rt, _native, _app) = build();
    let err = call_handler(&rt, "start", start_payload(0, b"fail")).expect_err("refused");
    assert_eq!(
        TunnelError::try_from_istmo(err).expect("domain error"),
        TunnelError::Failed("handler refused".into())
    );
}

#[test]
fn open_surfaces_native_refusals_as_tunnel_errors() {
    let (_rt, native, app) = build();
    let client = app.client.get().unwrap();
    // Two exclusions: the scripted native side refuses them, as Android
    // before 13 refuses any.
    let config = TunnelConfig::builder("s")
        .address("10.0.0.1".parse().unwrap())
        .exclude("192.168.0.0/16".parse().unwrap())
        .exclude("10.1.0.0/16".parse().unwrap())
        .build()
        .unwrap();
    let err = pollster::block_on(client.open(config)).expect_err("refused");
    assert!(matches!(
        err,
        OpenError::Tunnel(TunnelError::Unsupported(_))
    ));
    assert_eq!(native.0.lock().unwrap().configs.len(), 0);
}

#[test]
fn underlay_stream_reaches_rust() {
    let (_rt, _native, app) = build();
    let client = app.client.get().unwrap();
    let stream = client.underlay().expect("stream opened");
    let istmo_core::StreamItem::Event(first) = stream.recv().expect("first path") else {
        panic!("expected an underlay path");
    };
    assert!(first.available);
    assert_eq!(first.kind, UnderlayKind::Wifi);
}
