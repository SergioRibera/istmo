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
    AlwaysOn, DeviceSecurity, DnsConfig, Established, ForegroundNotification, Framing, IpAddress,
    IpNet, LifecycleEvent, OpenError, PacketPath, ProcessExit, StartTrigger, StopReason,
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
    /// Behave like the iOS provider: `establish` returns no descriptor.
    provider: bool,
    /// Native ends of `packetFlow` bridges, as the Swift pump owns them.
    flows: Vec<std::os::unix::net::UnixDatagram>,
    to_app: Vec<Vec<u8>>,
    notifications: Vec<Option<ForegroundNotification>>,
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
        let mut log = self.0.lock().unwrap();
        log.configs.push(config);
        if log.provider {
            return Ok(Established { fd: None });
        }
        let (read, write) = pipe();
        log.peers.push(write);
        drop(log);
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
            interface: Some("wlan0".into()),
            dns_servers: vec![std::net::IpAddr::from([192, 168, 1, 1]).into()],
        })
        .unwrap();
        rx
    }

    async fn bind_to_underlay(&self, _fd: i32) -> Result<(), TunnelError> {
        Ok(())
    }

    async fn provider_configuration(&self) -> Result<Vec<u8>, TunnelError> {
        Ok(b"saved".to_vec())
    }

    async fn always_on(&self) -> Result<AlwaysOn, TunnelError> {
        Err(TunnelError::Unsupported("always-on state".into()))
    }

    async fn send_to_app(&self, message: Vec<u8>) -> Result<(), TunnelError> {
        self.0.lock().unwrap().to_app.push(message);
        Ok(())
    }

    async fn attach_packet_flow(&self, fd: i32) -> Result<(), TunnelError> {
        use std::os::fd::FromRawFd;
        // SAFETY: on success the native side owns the descriptor, as the
        // Swift pump does.
        let socket = unsafe { std::os::unix::net::UnixDatagram::from_raw_fd(fd) };
        self.0.lock().unwrap().flows.push(socket);
        Ok(())
    }

    async fn set_notification(
        &self,
        notification: Option<ForegroundNotification>,
    ) -> Result<(), TunnelError> {
        self.0.lock().unwrap().notifications.push(notification);
        Ok(())
    }

    async fn device_security(&self) -> Result<DeviceSecurity, TunnelError> {
        Ok(DeviceSecurity {
            secure_lock: Some(true),
            storage_encrypted: Some(true),
            os_version: Some("14".into()),
            security_patch: Some("2026-11-05".into()),
        })
    }

    async fn process_exits(&self) -> Result<Vec<ProcessExit>, TunnelError> {
        Ok(vec![ProcessExit {
            timestamp_ms: 1_766_000_000_000,
            process: "app:tunnel".into(),
            reason: "anr".into(),
            description: Some("input dispatching timed out".into()),
            status: 0,
        }])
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
    events: Arc<Mutex<Vec<LifecycleEvent>>>,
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

    async fn lifecycle(&self, event: LifecycleEvent) {
        self.events.lock().unwrap().push(event);
    }

    async fn app_message(&self, message: Vec<u8>) -> Result<Vec<u8>, TunnelError> {
        let client = self.client.get().expect("client set");
        client.send_to_app(message.clone()).await?;
        let mut answer = message;
        answer.reverse();
        Ok(answer)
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
    let (rt, native, app) = build();
    call_handler(&rt, "start", start_payload(0, &[])).expect("start");
    let log = native.0.lock().unwrap();
    let peer = log
        .peers
        .first()
        .expect("a tunnel pipe")
        .try_clone()
        .unwrap();
    drop(log);
    assert!(!reader_closed(&peer), "the device holds the read end");
    // StopReason::Revoked = 1.
    call_handler(&rt, "stop", vec![1]).expect("stop");
    assert_eq!(*app.stopped.lock().unwrap(), vec![StopReason::Revoked]);
    // The device was the only holder of the pipe's read end. Asking the
    // write end cannot be fooled by another test reusing the descriptor
    // number, as querying the closed number would be.
    assert!(
        reader_closed(&peer),
        "the device's descriptor is still open"
    );
}

/// Whether every read end of the pipe whose write end is `write` is
/// closed: `poll` then reports `POLLERR` on the write end.
fn reader_closed(write: &std::os::fd::OwnedFd) -> bool {
    let mut poll = libc::pollfd {
        fd: write.as_raw_fd(),
        events: libc::POLLOUT,
        revents: 0,
    };
    // SAFETY: `poll` points to one live `pollfd` for the call, which does
    // not wait (timeout 0).
    let ready = unsafe { libc::poll(&raw mut poll, 1, 0) };
    assert!(ready >= 0, "poll: {}", std::io::Error::last_os_error());
    poll.revents & libc::POLLERR != 0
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

/// Without a `VpnService` or a packet tunnel provider the synchronous
/// handle refuses, as `io::ErrorKind::Unsupported` for socket hooks.
#[cfg(not(any(
    target_os = "android",
    target_os = "ios",
    target_os = "macos",
    target_os = "tvos"
)))]
#[test]
fn protect_handle_is_unsupported_without_a_vpn_service() {
    let (_rt, _native, app) = build();
    let protect = app.client.get().unwrap().protect_handle().unwrap();
    let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
    let hook =
        move |socket: &std::net::UdpSocket| -> std::io::Result<()> { Ok(protect.protect(socket)?) };
    assert_eq!(
        hook(&socket).unwrap_err().kind(),
        std::io::ErrorKind::Unsupported
    );
    assert_eq!(
        protect.protect(&socket),
        Err(istmo_vpn::ProtectError::Unsupported)
    );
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
    let servers: Vec<_> = first.dns_servers.iter().map(IpAddress::ip).collect();
    assert_eq!(servers, [Some(std::net::IpAddr::from([192, 168, 1, 1]))]);
}

#[test]
fn lifecycle_events_reach_the_handler() {
    let (rt, _native, app) = build();
    // LifecycleEvent::Sleep = 0, Wake = 1, as `IstmoTunnelHandler` writes them.
    call_handler(&rt, "lifecycle", vec![0]).expect("sleep");
    call_handler(&rt, "lifecycle", vec![1]).expect("wake");
    assert_eq!(
        *app.events.lock().unwrap(),
        vec![LifecycleEvent::Sleep, LifecycleEvent::Wake]
    );
}

#[test]
fn app_messages_round_trip_through_the_handler() {
    let (rt, native, _app) = build();
    // `Bincode.writeBytes`: varint length, then the bytes.
    let answer = call_handler(&rt, "app_message", vec![3, 1, 2, 3]).expect("answered");
    // The answer is a `Vec<u8>`, read back with `Bincode.readBytes`.
    assert_eq!(answer, vec![3, 3, 2, 1]);
    assert_eq!(native.0.lock().unwrap().to_app, vec![vec![1, 2, 3]]);
}

#[test]
fn provider_without_descriptor_falls_back_to_packet_flow() {
    let (_rt, native, app) = build();
    native.0.lock().unwrap().provider = true;
    let client = app.client.get().unwrap();
    let config = TunnelConfig::builder("s")
        .address("10.0.0.1".parse().unwrap())
        .build()
        .unwrap();
    let device = pollster::block_on(client.open(config.clone())).expect("bridged");
    assert!(device.uses_packet_flow());
    assert!(device.is_owned());
    assert_eq!(device.framing(), Framing::RawIp);

    // A packet the provider read from `packetFlow` comes out of the device...
    let flow = native.0.lock().unwrap().flows.remove(0);
    flow.send(&[0x45, 0, 0, 20]).unwrap();
    let mut buf = [0; 16];
    // SAFETY: `buf` is valid for `buf.len()` bytes; the device's
    // descriptor is open.
    let read = unsafe { libc::read(device.as_raw_fd(), buf.as_mut_ptr().cast(), buf.len()) };
    assert_eq!(read, 4);
    // ...and a packet Rust writes reaches the provider's end.
    // SAFETY: as above, writing 2 initialised bytes.
    let written = unsafe { libc::write(device.as_raw_fd(), [0x60u8, 0].as_ptr().cast(), 2) };
    assert_eq!(written, 2);
    assert_eq!(flow.recv(&mut buf).unwrap(), 2);

    // `Descriptor` refuses the bridge.
    let err = pollster::block_on(client.open_with(config, PacketPath::Descriptor))
        .expect_err("no descriptor");
    assert!(matches!(err, OpenError::NoDescriptor(_)));
}

#[test]
fn notifications_reach_the_native_side_whole() {
    let (_rt, native, app) = build();
    let client = app.client.get().unwrap();
    let full =
        ForegroundNotification::new("Estado de la VPN", "Conectado a Acme", "3 dispositivos")
            .big_text("3 dispositivos en línea. Este equipo es pixel-ana.")
            .sub_text("Acme")
            .public_text("acequia está activa")
            .since_ms(1_766_000_000_000)
            .small_icon("ic_stat_acequia")
            .open_uri("acequia://network")
            .stop_action("Desconectar");
    pollster::block_on(client.set_notification(Some(full.clone()))).expect("set");
    pollster::block_on(client.set_notification(None)).expect("removed");
    assert_eq!(
        native.0.lock().unwrap().notifications,
        vec![Some(full), None]
    );
}

#[test]
fn process_exits_reach_the_app_whole() {
    let (_rt, _native, app) = build();
    let client = app.client.get().unwrap();
    let exits = pollster::block_on(client.process_exits()).expect("read");
    assert_eq!(exits.len(), 1);
    assert_eq!(exits[0].reason, "anr");
    assert_eq!(exits[0].process, "app:tunnel");
}

#[test]
fn device_security_reaches_the_app_whole() {
    let (_rt, _native, app) = build();
    let client = app.client.get().unwrap();
    let security = pollster::block_on(client.device_security()).expect("read");
    assert_eq!(
        security,
        DeviceSecurity {
            secure_lock: Some(true),
            storage_encrypted: Some(true),
            os_version: Some("14".into()),
            security_patch: Some("2026-11-05".into()),
        }
    );
}
