//! Linux end-to-end tests of the desktop primitives against a real TUN
//! device and rtnetlink, each in its own unprivileged user and network
//! namespace: the test re-runs itself under `unshare -rn` (no root
//! needed). Where user namespaces are unavailable the tests say so and
//! pass without running.
//!
//! A mirror thread reads every frame the kernel routes into the tunnel,
//! splits GSO super-packets, swaps source and destination (addresses and
//! ports) and writes the packets back coalesced, so a socket on
//! `10.77.0.1` talking to `10.77.0.2` talks to itself through the whole
//! path: kernel → TUN (offloads) → segmentation → coalescing → TUN →
//! kernel.
//!
//! The tunnels keep istmo's default root qdisc, `noqueue`: a host whose
//! `net.core.default_qdisc` is `cake` (which splits GSO packets by default)
//! would otherwise hand the TUN only MSS-sized packets, and the GSO path
//! would never be exercised.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "setup failures should fail the test")]

use std::io::{IoSlice, Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, UdpSocket};
use std::num::NonZeroUsize;
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::time::Duration;

use istmo_vpn::desktop::packet::gro::MAX_IOV;
use istmo_vpn::desktop::packet::gso::{MAX_FRAME, segment};
use istmo_vpn::desktop::packet::{Coalescer, GsoKind, IpHeader, VNET_HDR_LEN, VirtioNetHdr};
use istmo_vpn::desktop::{
    AddressScope, BypassChange, CandidateFilter, FrameFormat, Gateway, Interface, InterfaceAddress,
    IpPrefix, Journal, LinkConfig, LinkSetup, NetworkInterfaces, NetworkMonitor, QueueDiscipline,
    Recovered, RouteGuard, RouteGuardConfig, SocketBypass, SocketBypassConfig, Tun, TunConfig,
    TunQueue,
};

const ENV: &str = "ISTMO_VPN_IN_NETNS";
const LOCAL4: Ipv4Addr = Ipv4Addr::new(10, 77, 0, 1);
const REMOTE4: Ipv4Addr = Ipv4Addr::new(10, 77, 0, 2);
const LOCAL6: Ipv6Addr = Ipv6Addr::new(0xfd77, 0, 0, 0, 0, 0, 0, 1);
const REMOTE6: Ipv6Addr = Ipv6Addr::new(0xfd77, 0, 0, 0, 0, 0, 0, 2);

/// Runs `test` inside a fresh user and network namespace. Returns `true`
/// in the namespace (run the body), `false` in the parent (done).
fn in_netns(test: &str) -> bool {
    if std::env::var_os(ENV).is_some() {
        return true;
    }
    let exe = std::env::current_exe().unwrap();
    let probe = Command::new("unshare").args(["-rn", "true"]).status();
    if !probe.is_ok_and(|status| status.success()) {
        eprintln!("{test}: skipped, `unshare -rn` is unavailable (no user namespaces)");
        return false;
    }
    let status = Command::new("unshare")
        .arg("-rn")
        .arg(exe)
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env(ENV, "1")
        .status()
        .unwrap();
    assert!(status.success(), "{test} failed inside the namespace");
    false
}

fn journal(tag: &str) -> Journal {
    Journal::at(std::env::temp_dir().join(format!(
        "istmo-vpn-netns-{tag}-{}.journal",
        std::process::id()
    )))
}

fn config() -> LinkConfig {
    LinkConfig::default()
        .address(IpPrefix::host(IpAddr::V4(LOCAL4)))
        .address(IpPrefix::host(IpAddr::V6(LOCAL6)))
        .route("10.77.0.0/24".parse().unwrap())
        .route("fd77::/64".parse().unwrap())
}

/// Swaps source/destination addresses and the transport ports; checksums
/// stay valid because the sums commute.
fn mirror(packet: &mut [u8]) {
    let Ok(header) = IpHeader::parse(packet) else {
        return;
    };
    let (src, dst, len) = if header.is_v6() {
        (8, 24, 16)
    } else {
        (12, 16, 4)
    };
    let mut tmp = [0u8; 16];
    tmp[..len].copy_from_slice(&packet[src..src + len]);
    packet.copy_within(dst..dst + len, src);
    packet[dst..dst + len].copy_from_slice(&tmp[..len]);
    let l4 = header.l4_offset;
    if matches!(header.protocol, 6 | 17) && packet.len() >= l4 + 4 {
        let mut ports = [0u8; 4];
        ports.copy_from_slice(&packet[l4..l4 + 4]);
        packet[l4..l4 + 2].copy_from_slice(&ports[2..4]);
        packet[l4 + 2..l4 + 4].copy_from_slice(&ports[0..2]);
    }
}

/// GSO super-packets the mirror read, per kind.
#[derive(Debug, Default)]
struct GsoSeen {
    tcp4: AtomicUsize,
    tcp6: AtomicUsize,
    udp: AtomicUsize,
}

impl GsoSeen {
    fn count(&self, kind: GsoKind) {
        let counter = match kind {
            GsoKind::None => return,
            GsoKind::TcpV4 => &self.tcp4,
            GsoKind::TcpV6 => &self.tcp6,
            GsoKind::UdpL4 => &self.udp,
        };
        counter.fetch_add(1, Ordering::Relaxed);
    }
}

/// Reads frames, mirrors their packets and writes them back until `stop`.
fn run_mirror(queue: &mut TunQueue, stop: &AtomicBool, gso: &GsoSeen) {
    let coalesce = queue.offloads().coalesce();
    let mut frame = vec![0u8; MAX_FRAME];
    let mut out = vec![0u8; 4 * MAX_FRAME];
    let mut coalescer = Coalescer::new(coalesce);
    while !stop.load(Ordering::Relaxed) {
        let read = async_io::block_on(async {
            futures_lite_timeout(queue.recv(&mut frame), Duration::from_millis(50)).await
        });
        let Some(read) = read else { continue };
        let len = read.unwrap();
        let mut packets: Vec<Vec<u8>> = Vec::new();
        match queue.frame_format() {
            FrameFormat::Ip => packets.push(frame[..len].to_vec()),
            FrameFormat::VirtioNet => {
                let hdr = VirtioNetHdr::decode(&frame[..len]).unwrap();
                let packet = &mut frame[VNET_HDR_LEN..len];
                if hdr.gso == GsoKind::None {
                    istmo_vpn::desktop::packet::gso::complete_checksum(&hdr, packet).unwrap();
                    packets.push(packet.to_vec());
                } else {
                    gso.count(hdr.gso);
                    let mut ranges = Vec::new();
                    segment(&hdr, packet, &mut out, 0, |range| {
                        ranges.push(range);
                        true
                    })
                    .unwrap();
                    packets.extend(ranges.into_iter().map(|r| out[r].to_vec()));
                }
            }
        }
        for packet in &mut packets {
            mirror(packet);
        }
        async_io::block_on(async {
            match queue.frame_format() {
                FrameFormat::Ip => {
                    for packet in &packets {
                        queue.send(packet).await.unwrap();
                    }
                }
                FrameFormat::VirtioNet => {
                    coalescer.plan(&packets);
                    let mut slices = [IoSlice::new(&[]); MAX_IOV];
                    for index in 0..coalescer.frames() {
                        let used = coalescer.io_slices(&packets, index, &mut slices);
                        queue.send_vectored(&slices[..used]).await.unwrap();
                    }
                }
            }
        });
    }
}

/// `future` or `None` after `timeout`.
async fn futures_lite_timeout<F: std::future::Future>(
    future: F,
    timeout: Duration,
) -> Option<F::Output> {
    let timer = async {
        async_io::Timer::after(timeout).await;
        None
    };
    let future = async { Some(future.await) };
    race(future, timer).await
}

async fn race<T>(
    a: impl std::future::Future<Output = T>,
    b: impl std::future::Future<Output = T>,
) -> T {
    let mut a = std::pin::pin!(a);
    let mut b = std::pin::pin!(b);
    std::future::poll_fn(|cx| {
        if let std::task::Poll::Ready(value) = a.as_mut().poll(cx) {
            return std::task::Poll::Ready(value);
        }
        b.as_mut().poll(cx)
    })
    .await
}

/// A configured tunnel with a mirror thread.
struct Mirrored {
    interface: Interface,
    setup: Option<LinkSetup>,
    /// The kernel accepted UDP segmentation offload.
    uso: bool,
    gso: Arc<GsoSeen>,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Mirrored {
    fn start(offload: bool, tag: &str) -> Self {
        let tun = Tun::create(&TunConfig::default().name("mirror%d").offload(offload)).unwrap();
        assert_eq!(
            tun.frame_format(),
            if offload {
                FrameFormat::VirtioNet
            } else {
                FrameFormat::Ip
            }
        );
        let uso = tun.offloads().uso;
        assert!(tun.qdisc_replaced());
        let (interface, mut queues) = tun.into_parts();
        let setup =
            async_io::block_on(LinkSetup::apply(&interface, &config(), journal(tag))).unwrap();
        // Set while the link was down, still in place once it is up.
        assert!(
            root_qdisc(interface.name()).starts_with("noqueue"),
            "{}",
            root_qdisc(interface.name())
        );
        let mut queue = queues.pop().unwrap();
        let stop = Arc::new(AtomicBool::new(false));
        let gso = Arc::new(GsoSeen::default());
        let thread = {
            let stop = Arc::clone(&stop);
            let gso = Arc::clone(&gso);
            std::thread::spawn(move || run_mirror(&mut queue, &stop, &gso))
        };
        Self {
            interface,
            setup: Some(setup),
            uso,
            gso,
            stop,
            thread: Some(thread),
        }
    }
}

impl Drop for Mirrored {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(thread) = self.thread.take() {
            thread.join().unwrap();
        }
        if let Some(setup) = self.setup.take() {
            async_io::block_on(setup.cleanup()).unwrap();
        }
    }
}

/// A TCP connection to itself (simultaneous open through the mirror)
/// carrying `bytes`; returns what came back.
fn tcp_through_tunnel(local: IpAddr, remote: IpAddr, bytes: &[u8]) -> Vec<u8> {
    let socket = socket2::Socket::new(
        socket2::Domain::for_address(SocketAddr::new(local, 0)),
        socket2::Type::STREAM,
        None,
    )
    .unwrap();
    socket.bind(&SocketAddr::new(local, 41_000).into()).unwrap();
    // The mirrored SYN arrives at the connecting socket itself.
    socket
        .connect_timeout(
            &SocketAddr::new(remote, 41_000).into(),
            Duration::from_secs(5),
        )
        .unwrap();
    let stream: TcpStream = socket.into();
    stream
        .set_read_timeout(Some(Duration::from_secs(10)))
        .unwrap();
    let mut reader = stream.try_clone().unwrap();
    let expected = bytes.len();
    let receiver = std::thread::spawn(move || {
        let mut got = vec![0u8; expected];
        reader.read_exact(&mut got).unwrap();
        got
    });
    let mut writer = stream;
    writer.write_all(bytes).unwrap();
    receiver.join().unwrap()
}

fn payload(len: usize) -> Vec<u8> {
    (0..len).map(|i| u8::try_from(i % 251).unwrap()).collect()
}

#[test]
fn tcp_and_udp_cross_an_offloading_tunnel() {
    if !in_netns("tcp_and_udp_cross_an_offloading_tunnel") {
        return;
    }
    let mirrored = Mirrored::start(true, "offload");
    assert!(mirrored.interface.name().starts_with("mirror"));

    let data = payload(8 << 20);
    assert_eq!(
        tcp_through_tunnel(IpAddr::V4(LOCAL4), IpAddr::V4(REMOTE4), &data),
        data
    );
    assert_eq!(
        tcp_through_tunnel(IpAddr::V6(LOCAL6), IpAddr::V6(REMOTE6), &data),
        data
    );

    // The kernel handed out TCP super-packets, which `segment` split.
    let tcp4 = mirrored.gso.tcp4.load(Ordering::Relaxed);
    let tcp6 = mirrored.gso.tcp6.load(Ordering::Relaxed);
    assert!(tcp4 >= 16, "{tcp4} TCPv4 super-packets for 8 MiB");
    assert!(tcp6 >= 16, "{tcp6} TCPv6 super-packets for 8 MiB");

    let udp = UdpSocket::bind(SocketAddr::new(IpAddr::V4(LOCAL4), 42_000)).unwrap();
    udp.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    udp.send_to(b"ping", SocketAddr::new(IpAddr::V4(REMOTE4), 42_000))
        .unwrap();
    let mut buf = [0u8; 16];
    let (len, from) = udp.recv_from(&mut buf).unwrap();
    assert_eq!(&buf[..len], b"ping");
    assert_eq!(from, SocketAddr::new(IpAddr::V4(REMOTE4), 42_000));

    // UDP segmentation (USO, Linux 6.2+): eight datagrams in one send
    // reach the TUN as one super-packet and come back as eight.
    if mirrored.uso {
        set_udp_segment(&udp, 1000);
        let datagrams = payload(8000);
        udp.send_to(&datagrams, SocketAddr::new(IpAddr::V4(REMOTE4), 42_000))
            .unwrap();
        let mut buf = [0u8; 2000];
        for chunk in datagrams.chunks(1000) {
            let (len, _) = udp.recv_from(&mut buf).unwrap();
            assert_eq!(&buf[..len], chunk);
        }
        assert!(mirrored.gso.udp.load(Ordering::Relaxed) >= 1);
    }
}

/// `UDP_SEGMENT`: sends larger than `size` leave as one GSO packet.
fn set_udp_segment(socket: &UdpSocket, size: libc::c_int) {
    // `UDP_SEGMENT` from `<linux/udp.h>`.
    const UDP_SEGMENT: libc::c_int = 103;
    let len = libc::socklen_t::try_from(size_of::<libc::c_int>()).unwrap();
    // SAFETY: `socket` is open and the option value is a live `c_int`
    // of `len` bytes for the call.
    let rc = unsafe {
        libc::setsockopt(
            std::os::fd::AsRawFd::as_raw_fd(socket),
            libc::SOL_UDP,
            UDP_SEGMENT,
            (&raw const size).cast(),
            len,
        )
    };
    assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
}

#[test]
fn tcp_crosses_a_plain_tunnel() {
    if !in_netns("tcp_crosses_a_plain_tunnel") {
        return;
    }
    let _mirrored = Mirrored::start(false, "plain");
    let data = payload(1 << 20);
    assert_eq!(
        tcp_through_tunnel(IpAddr::V6(LOCAL6), IpAddr::V6(REMOTE6), &data),
        data
    );
}

#[test]
fn offloads_and_queues() {
    if !in_netns("offloads_and_queues") {
        return;
    }
    let tun = Tun::create(
        &TunConfig::default()
            .name("multi%d")
            .queues(NonZeroUsize::new(4).unwrap())
            .mtu(1400),
    )
    .unwrap();
    assert_eq!(tun.queue_count(), 4);
    assert!(tun.offloads().csum && tun.offloads().tso);
    assert_eq!(tun.mtu(), 1400);
    let found = Interface::by_name(tun.interface().name()).unwrap();
    assert_eq!(found.index(), tun.interface().index());
    assert_eq!(interface_mtu(found.name()), 1400);
    drop(tun);
    assert!(Interface::by_name(found.name()).is_err());

    // Keeping the system qdisc: nothing replaced, the kernel's default
    // attaches when the link comes up.
    let tun = Tun::create(
        &TunConfig::default()
            .name("system%d")
            .queue_discipline(QueueDiscipline::System),
    )
    .unwrap();
    assert!(!tun.qdisc_replaced());
    let name = tun.interface().name().to_owned();
    ip(&format!("link set {name} up"));
    let shown = root_qdisc(&name);
    assert!(!shown.starts_with("noqueue"), "{shown}");
}

/// The root qdisc line of `tc qdisc show dev <name>`.
fn root_qdisc(name: &str) -> String {
    let out = Command::new("tc")
        .args(["qdisc", "show", "dev", name, "root"])
        .output()
        .unwrap();
    let shown = String::from_utf8_lossy(&out.stdout);
    shown
        .lines()
        .next()
        .unwrap_or_default()
        .trim_start_matches("qdisc ")
        .to_owned()
}

/// `SIOCGIFMTU` (`/sys` still shows the parent namespace).
fn interface_mtu(name: &str) -> i32 {
    let socket = UdpSocket::bind("0.0.0.0:0");
    // In an empty namespace without addresses binding INADDR_ANY works.
    let socket = socket.unwrap();
    let mut request = [0u8; 40];
    request[..name.len()].copy_from_slice(name.as_bytes());
    // SAFETY: `request` is a zeroed `struct ifreq` (40 bytes) holding the
    // name; the kernel writes `ifr_mtu` into it.
    let rc = unsafe {
        libc::ioctl(
            std::os::fd::AsRawFd::as_raw_fd(&socket),
            libc::SIOCGIFMTU,
            request.as_mut_ptr(),
        )
    };
    assert_eq!(rc, 0);
    i32::from_ne_bytes([request[16], request[17], request[18], request[19]])
}

fn can_bind(ip: IpAddr) -> bool {
    UdpSocket::bind(SocketAddr::new(ip, 0)).is_ok()
}

fn can_route(ip: IpAddr) -> bool {
    let local = if ip.is_ipv6() {
        IpAddr::V6(Ipv6Addr::UNSPECIFIED)
    } else {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    };
    let socket = UdpSocket::bind(SocketAddr::new(local, 0)).unwrap();
    socket.connect(SocketAddr::new(ip, 9)).is_ok()
}

#[test]
fn update_cleanup_and_recovery() {
    if !in_netns("update_cleanup_and_recovery") {
        return;
    }
    // A persistent-looking case: the TUN stays open while a "crashed" run's
    // configuration is recovered.
    let tun = Tun::create(&TunConfig::default().name("journal%d")).unwrap();
    let interface = tun.interface().clone();
    let journal = journal("recovery");

    let mut setup =
        async_io::block_on(LinkSetup::apply(&interface, &config(), journal.clone())).unwrap();
    assert!(can_bind(IpAddr::V4(LOCAL4)));
    assert!(can_bind(IpAddr::V6(LOCAL6)), "IPv6 usable at once (no DAD)");
    assert!(can_route(IpAddr::V4(REMOTE4)));
    assert!(journal.path().exists());

    // Dropping the IPv4 address and route leaves the IPv6 ones.
    let v6_only = LinkConfig::default()
        .address(IpPrefix::host(IpAddr::V6(LOCAL6)))
        .route("fd77::/64".parse().unwrap());
    async_io::block_on(setup.update(&v6_only)).unwrap();
    assert!(!can_bind(IpAddr::V4(LOCAL4)));
    assert!(!can_route(IpAddr::V4(REMOTE4)));
    assert!(can_route(IpAddr::V6(REMOTE6)));
    async_io::block_on(setup.update(&config())).unwrap();
    assert!(can_bind(IpAddr::V4(LOCAL4)));

    // Clean shutdown: everything removed, no journal left.
    async_io::block_on(setup.cleanup()).unwrap();
    assert!(!can_bind(IpAddr::V4(LOCAL4)));
    assert!(!can_route(IpAddr::V6(REMOTE6)));
    assert!(!journal.path().exists());

    // Crash: the setup is forgotten; the next start undoes it.
    let crashed =
        async_io::block_on(LinkSetup::apply(&interface, &config(), journal.clone())).unwrap();
    std::mem::forget(crashed);
    assert!(can_bind(IpAddr::V4(LOCAL4)));
    let recovered = async_io::block_on(LinkSetup::recover(&journal)).unwrap();
    assert_eq!(
        recovered,
        Recovered {
            addresses: 2,
            routes: 2,
            bypass: 0,
        }
    );
    assert!(!can_bind(IpAddr::V4(LOCAL4)));
    assert!(!can_bind(IpAddr::V6(LOCAL6)));
    assert!(!can_route(IpAddr::V4(REMOTE4)));
    assert!(!journal.path().exists());

    // `apply` recovers by itself too.
    let crashed =
        async_io::block_on(LinkSetup::apply(&interface, &config(), journal.clone())).unwrap();
    std::mem::forget(crashed);
    let again = async_io::block_on(LinkSetup::apply(
        &interface,
        &LinkConfig::default().route("10.78.0.0/16".parse().unwrap()),
        journal.clone(),
    ))
    .unwrap();
    assert!(!can_bind(IpAddr::V4(LOCAL4)));
    assert!(can_route("10.78.1.1".parse().unwrap()));
    async_io::block_on(again.cleanup()).unwrap();

    // A journal whose interface is gone is simply removed.
    let crashed =
        async_io::block_on(LinkSetup::apply(&interface, &config(), journal.clone())).unwrap();
    std::mem::forget(crashed);
    drop(tun);
    let recovered = async_io::block_on(LinkSetup::recover(&journal)).unwrap();
    assert_eq!(recovered, Recovered::default());
    assert!(!journal.path().exists());
}

/// Runs `ip` (iproute2) inside the namespace to build the fake underlay.
fn ip(args: &str) {
    let status = Command::new("ip")
        .args(args.split_whitespace())
        .status()
        .unwrap();
    assert!(status.success(), "ip {args}");
}

/// `ip route get <dst> [selectors]` output.
fn route_get(destination: &str) -> String {
    let out = Command::new("ip")
        .args(["route", "get"])
        .args(destination.split_whitespace())
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A veth pair with `address` on `name` and its far end up.
fn underlay(name: &str, peer: &str, v4: &str, v6: &str) {
    ip(&format!("link add {name} type veth peer name {peer}"));
    ip(&format!("addr add {v4} dev {name}"));
    ip(&format!("-6 addr add {v6} dev {name} nodad"));
    ip(&format!("link set {name} up"));
    ip(&format!("link set {peer} up"));
}

#[test]
fn bypass_routes_follow_the_physical_gateway() {
    if !in_netns("bypass_routes_follow_the_physical_gateway") {
        return;
    }
    underlay("phys0", "phys0p", "192.0.2.2/24", "2001:db8:1::2/64");
    ip("route add default via 192.0.2.1 dev phys0");
    ip("-6 route add default via 2001:db8:1::1 dev phys0");

    let gateway = async_io::block_on(Gateway::find(false, None))
        .unwrap()
        .unwrap();
    assert_eq!(gateway.interface().name(), "phys0");
    assert_eq!(gateway.address(), Some("192.0.2.1".parse().unwrap()));
    let gateway6 = async_io::block_on(Gateway::find(true, None))
        .unwrap()
        .unwrap();
    assert_eq!(gateway6.address(), Some("2001:db8:1::1".parse().unwrap()));

    // A full tunnel: both default routes into the TUN.
    let tun = Tun::create(&TunConfig::default().name("exit%d")).unwrap();
    let interface = tun.interface().clone();
    let full = config()
        .route("0.0.0.0/0".parse().unwrap())
        .route("::/0".parse().unwrap());
    let journal = journal("bypass");
    let mut setup =
        async_io::block_on(LinkSetup::apply(&interface, &full, journal.clone())).unwrap();
    assert!(
        route_get("8.8.8.8").contains(interface.name()),
        "{}",
        route_get("8.8.8.8")
    );
    // The physical default route is still there underneath.
    let still = async_io::block_on(Gateway::find(false, Some(&interface)))
        .unwrap()
        .unwrap();
    assert_eq!(still.interface().name(), "phys0");

    let endpoints: [IpAddr; 2] = [
        "198.51.100.7".parse().unwrap(),
        "2001:db8:ff::7".parse().unwrap(),
    ];
    async_io::block_on(setup.set_bypass(&endpoints)).unwrap();
    assert_eq!(setup.bypass().len(), 2);
    let via = route_get("198.51.100.7");
    assert!(via.contains("via 192.0.2.1 dev phys0"), "{via}");
    let via6 = route_get("2001:db8:ff::7");
    assert!(via6.contains("via 2001:db8:1::1 dev phys0"), "{via6}");
    assert!(!async_io::block_on(setup.refresh_bypass()).unwrap());

    // The default gateway moves to another link.
    underlay("phys1", "phys1p", "203.0.113.2/24", "2001:db8:2::2/64");
    ip("route replace default via 203.0.113.1 dev phys1");
    assert!(async_io::block_on(setup.refresh_bypass()).unwrap());
    let moved = route_get("198.51.100.7");
    assert!(moved.contains("via 203.0.113.1 dev phys1"), "{moved}");
    assert!(!async_io::block_on(setup.refresh_bypass()).unwrap());

    // Clean shutdown removes the bypass routes too.
    async_io::block_on(setup.cleanup()).unwrap();
    let shown = Command::new("ip")
        .args(["route", "show", "198.51.100.7"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "");

    // Crash: the next run's recovery removes the bypass routes.
    let mut crashed =
        async_io::block_on(LinkSetup::apply(&interface, &full, journal.clone())).unwrap();
    async_io::block_on(crashed.set_bypass(&endpoints)).unwrap();
    std::mem::forget(crashed);
    let recovered = async_io::block_on(LinkSetup::recover(&journal)).unwrap();
    assert_eq!(recovered.bypass, 2);
    assert_eq!(recovered.routes, 4);
    let shown = Command::new("ip")
        .args(["route", "show", "198.51.100.7"])
        .output()
        .unwrap();
    assert_eq!(String::from_utf8_lossy(&shown.stdout), "");
    // The physical default route survived everything.
    let left = async_io::block_on(Gateway::find(false, None))
        .unwrap()
        .unwrap();
    assert_eq!(left.interface().name(), "phys1");
    drop(tun);
}

/// A raw `AF_PACKET` socket seeing the IP packets that arrive on `name`
/// (the far end of an underlay veth), with a short receive timeout.
fn capture(name: &str) -> std::os::fd::OwnedFd {
    use std::os::fd::FromRawFd;
    let index = Interface::by_name(name).unwrap().index();
    let protocol = u16::try_from(libc::ETH_P_ALL).unwrap().to_be();
    // SAFETY: plain socket creation; the descriptor is owned below.
    let fd = unsafe { libc::socket(libc::AF_PACKET, libc::SOCK_DGRAM, i32::from(protocol)) };
    assert!(fd >= 0, "{}", std::io::Error::last_os_error());
    // SAFETY: `fd` is a fresh descriptor nothing else owns.
    let socket = unsafe { std::os::fd::OwnedFd::from_raw_fd(fd) };
    // SAFETY: an all-zero `sockaddr_ll` is valid; the fields set below
    // bind it to the interface.
    let mut address: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    address.sll_family = u16::try_from(libc::AF_PACKET).unwrap();
    address.sll_protocol = protocol;
    address.sll_ifindex = i32::try_from(index).unwrap();
    // SAFETY: `address` is a valid `sockaddr_ll` of the given length.
    let rc = unsafe {
        libc::bind(
            fd,
            (&raw const address).cast(),
            u32::try_from(size_of::<libc::sockaddr_ll>()).unwrap(),
        )
    };
    assert_eq!(rc, 0, "{}", std::io::Error::last_os_error());
    let timeout = libc::timeval {
        tv_sec: 0,
        tv_usec: 200_000,
    };
    // SAFETY: `timeout` outlives the call and the length is its size.
    let rc = unsafe {
        libc::setsockopt(
            fd,
            libc::SOL_SOCKET,
            libc::SO_RCVTIMEO,
            (&raw const timeout).cast(),
            u32::try_from(size_of::<libc::timeval>()).unwrap(),
        )
    };
    assert_eq!(rc, 0);
    socket
}

/// The source of the first packet to `destination` carrying `marker` that
/// `capture` sees within a second.
fn captured(capture: &std::os::fd::OwnedFd, destination: IpAddr, marker: &[u8]) -> Option<IpAddr> {
    use std::os::fd::AsRawFd;
    let deadline = std::time::Instant::now() + Duration::from_secs(1);
    let mut packet = [0u8; 2048];
    while std::time::Instant::now() < deadline {
        // SAFETY: `packet` is a live buffer of the given length.
        let len = unsafe {
            libc::recv(
                capture.as_raw_fd(),
                packet.as_mut_ptr().cast(),
                packet.len(),
                0,
            )
        };
        let Ok(len) = usize::try_from(len) else {
            continue;
        };
        if let Some(source) = carries(&packet[..len], destination, marker) {
            return Some(source);
        }
    }
    None
}

/// The source of `packet` when it goes to `destination` and carries
/// `marker`.
fn carries(packet: &[u8], destination: IpAddr, marker: &[u8]) -> Option<IpAddr> {
    let header = IpHeader::parse(packet).ok()?;
    let (source, dest) = if header.is_v6() {
        let src: [u8; 16] = packet.get(8..24)?.try_into().ok()?;
        let dst: [u8; 16] = packet.get(24..40)?.try_into().ok()?;
        (IpAddr::from(src), IpAddr::from(dst))
    } else {
        let src: [u8; 4] = packet.get(12..16)?.try_into().ok()?;
        let dst: [u8; 4] = packet.get(16..20)?.try_into().ok()?;
        (IpAddr::from(src), IpAddr::from(dst))
    };
    let found = dest == destination && packet.windows(marker.len()).any(|w| w == marker);
    found.then_some(source)
}

/// Whether the tunnel queue gets a packet to `destination` carrying
/// `marker` within half a second.
fn tunneled(queue: &mut TunQueue, destination: IpAddr, marker: &[u8]) -> bool {
    let deadline = std::time::Instant::now() + Duration::from_millis(500);
    let mut frame = vec![0u8; 65_535];
    while std::time::Instant::now() < deadline {
        let read = async_io::block_on(futures_lite_timeout(
            queue.recv(&mut frame),
            Duration::from_millis(100),
        ));
        if let Some(Ok(len)) = read
            && carries(&frame[..len], destination, marker).is_some()
        {
            return true;
        }
    }
    false
}

/// A veth underlay whose far end has a fixed MAC, and the gateway's
/// neighbour entries pointing at it, so packets routed via the gateway
/// leave at once (nobody answers ARP / neighbour discovery here).
fn underlay_with_gateway(name: &str, peer: &str, index: u8, gateway4: &str, gateway6: &str) {
    let v4 = gateway4.rsplit_once('.').unwrap().0;
    let v6 = gateway6.trim_end_matches('1');
    underlay(name, peer, &format!("{v4}.2/24"), &format!("{v6}2/64"));
    let mac = format!("02:00:00:00:00:{index:02x}");
    ip(&format!("link set {peer} address {mac}"));
    ip(&format!("neigh replace {gateway4} lladdr {mac} dev {name}"));
    ip(&format!(
        "-6 neigh replace {gateway6} lladdr {mac} dev {name}"
    ));
}

/// Each socket's datagram to its destination is seen on `capture`, from
/// the given source address.
fn leave_through(
    capture: &std::os::fd::OwnedFd,
    sends: [(&UdpSocket, IpAddr, &str); 2],
    marker: &[u8],
) {
    for (socket, destination, source) in sends {
        socket
            .send_to(marker, SocketAddr::new(destination, 9))
            .unwrap();
        assert_eq!(
            captured(capture, destination, marker),
            Some(source.parse().unwrap()),
            "{destination}"
        );
    }
}

/// `ip [-6] rule show` lines naming `mark`.
fn mark_rules(ipv6: bool, mark: u32) -> usize {
    let family = if ipv6 { "-6" } else { "-4" };
    let out = Command::new("ip")
        .args([family, "rule", "show"])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout)
        .lines()
        .filter(|line| line.contains(&format!("{mark:#x}")))
        .count()
}

/// `ip [-6] route show table <table>`.
fn table_routes(ipv6: bool, table: u32) -> String {
    let family = if ipv6 { "-6" } else { "-4" };
    let out = Command::new("ip")
        .args([family, "route", "show", "table", &table.to_string()])
        .output()
        .unwrap();
    String::from_utf8_lossy(&out.stdout).into_owned()
}

/// A clean shutdown removes the rules, the table and the journal; after a
/// crash the next start removes what was left, without duplicates, and
/// `recover` alone removes it too.
fn socket_bypass_cleanup_and_recovery(
    bypass: SocketBypass,
    interface: &Interface,
    config: &SocketBypassConfig,
    journal: &Journal,
) {
    let mark = config.firewall_mark().get();
    let table = config.routing_table();
    // Clean shutdown removes the rules, the table and the journal.
    async_io::block_on(bypass.cleanup()).unwrap();
    assert_eq!(mark_rules(false, mark) + mark_rules(true, mark), 0);
    assert!(!journal.path().exists());

    // Crash: the next start removes what was left, without duplicates;
    // `recover` alone removes it too.
    ip("route add default via 192.0.2.1 dev phys0");
    let crashed =
        async_io::block_on(SocketBypass::new(interface, config, journal.clone())).unwrap();
    std::mem::forget(crashed);
    assert!(table_routes(false, table).contains("phys0"));
    let again = async_io::block_on(SocketBypass::new(interface, config, journal.clone())).unwrap();
    assert_eq!(mark_rules(false, mark), 3);
    assert_eq!(mark_rules(true, mark), 3);
    std::mem::forget(again);
    async_io::block_on(SocketBypass::recover(journal)).unwrap();
    assert_eq!(mark_rules(false, mark) + mark_rules(true, mark), 0);
    assert_eq!(table_routes(false, table), "");
    assert!(!journal.path().exists());
}

#[test]
fn marked_sockets_bypass_a_full_tunnel() {
    if !in_netns("marked_sockets_bypass_a_full_tunnel") {
        return;
    }
    ip("link set lo up");
    underlay_with_gateway("phys0", "phys0p", 1, "192.0.2.1", "2001:db8:1::1");
    ip("route add default via 192.0.2.1 dev phys0");
    ip("-6 route add default via 2001:db8:1::1 dev phys0");

    let tun = Tun::create(&TunConfig::default().name("exit%d").offload(false)).unwrap();
    let (interface, mut queues) = tun.into_parts();
    let mut queue = queues.pop().unwrap();
    let full = config()
        .route("0.0.0.0/0".parse().unwrap())
        .route("::/0".parse().unwrap());
    let link = async_io::block_on(LinkSetup::apply(&interface, &full, journal("full"))).unwrap();

    let config = SocketBypassConfig::default();
    let mark = config.firewall_mark().get();
    let table = config.routing_table();
    let journal = journal("socket-bypass");
    let mut bypass =
        async_io::block_on(SocketBypass::new(&interface, &config, journal.clone())).unwrap();
    assert!(journal.path().exists());
    assert_eq!(mark_rules(false, mark), 3);
    assert_eq!(mark_rules(true, mark), 3);
    assert_eq!(
        bypass.gateway(false).unwrap().address(),
        Some("192.0.2.1".parse().unwrap())
    );

    let outside4: IpAddr = "198.51.100.7".parse().unwrap();
    let outside6: IpAddr = "2001:db8:ff::7".parse().unwrap();
    let marked4 = UdpSocket::bind("0.0.0.0:0").unwrap();
    let marked6 = UdpSocket::bind("[::]:0").unwrap();
    bypass.apply(&marked4).unwrap();
    bypass.apply(&marked6).unwrap();
    let plain4 = UdpSocket::bind("0.0.0.0:0").unwrap();
    let plain6 = UdpSocket::bind("[::]:0").unwrap();

    // The routing decision for the mark, then real datagrams: marked ones
    // leave through the physical link with its address, the same
    // destination from an unmarked socket goes into the tunnel.
    let via = route_get(&format!("{outside4} mark {mark:#x}"));
    assert!(via.contains("via 192.0.2.1 dev phys0"), "{via}");
    assert!(route_get(&outside4.to_string()).contains(interface.name()));
    let phys0 = capture("phys0p");
    leave_through(
        &phys0,
        [
            (&marked4, outside4, "192.0.2.2"),
            (&marked6, outside6, "2001:db8:1::2"),
        ],
        b"marked-0",
    );
    assert!(!tunneled(&mut queue, outside4, b"marked-0"));
    assert!(!tunneled(&mut queue, outside6, b"marked-0"));
    for (socket, destination) in [(&plain4, outside4), (&plain6, outside6)] {
        socket
            .send_to(b"plain-0", SocketAddr::new(destination, 9))
            .unwrap();
        assert!(
            tunneled(&mut queue, destination, b"plain-0"),
            "{destination}"
        );
        assert_eq!(captured(&phys0, destination, b"plain-0"), None);
    }
    assert_eq!(
        async_io::block_on(bypass.refresh()).unwrap(),
        BypassChange::Unchanged
    );

    // The default gateway moves to another link: the table follows it and
    // the same sockets keep bypassing without being touched.
    underlay_with_gateway("phys1", "phys1p", 2, "203.0.113.1", "2001:db8:2::1");
    ip("route replace default via 203.0.113.1 dev phys1");
    ip("-6 route replace default via 2001:db8:2::1 dev phys1");
    assert_eq!(
        async_io::block_on(bypass.refresh()).unwrap(),
        BypassChange::Rerouted
    );
    assert!(table_routes(false, table).contains("via 203.0.113.1 dev phys1"));
    assert!(table_routes(true, table).contains("via 2001:db8:2::1 dev phys1"));
    let phys1 = capture("phys1p");
    leave_through(
        &phys1,
        [
            (&marked4, outside4, "203.0.113.2"),
            (&marked6, outside6, "2001:db8:2::2"),
        ],
        b"marked-1",
    );
    assert_eq!(
        async_io::block_on(bypass.refresh()).unwrap(),
        BypassChange::Unchanged
    );

    // Offline: marked sockets fail rather than fall into the tunnel.
    ip("route del default via 203.0.113.1 dev phys1");
    ip("-6 route del default via 2001:db8:2::1 dev phys1");
    assert_eq!(
        async_io::block_on(bypass.refresh()).unwrap(),
        BypassChange::Rerouted
    );
    assert!(bypass.gateway(false).is_none());
    assert_eq!(table_routes(false, table), "");
    let refused = marked4.send_to(b"marked-2", SocketAddr::new(outside4, 9));
    assert!(refused.is_err(), "{refused:?}");
    assert!(!tunneled(&mut queue, outside4, b"marked-2"));

    socket_bypass_cleanup_and_recovery(bypass, &interface, &config, &journal);
    async_io::block_on(link.cleanup()).unwrap();
}

/// `ip [-6] rule show` lines of the guard's priorities.
fn guard_rules(config: &RouteGuardConfig) -> usize {
    ["-4", "-6"]
        .into_iter()
        .map(|family| {
            let out = Command::new("ip")
                .args([family, "rule", "show"])
                .output()
                .unwrap();
            String::from_utf8_lossy(&out.stdout)
                .lines()
                .filter(|line| {
                    (config.rule_priority()..config.rule_priority() + 3)
                        .any(|priority| line.starts_with(&format!("{priority}:")))
                })
                .count()
        })
        .sum()
}

/// Whether the route to each destination goes through `device`.
fn all_through(device: &str, destinations: &[&str]) {
    for destination in destinations {
        let route = route_get(destination);
        assert!(
            route.contains(&format!("dev {device} ")),
            "{destination} should use {device}: {route}"
        );
    }
}

#[test]
fn a_hostile_local_network_takes_nothing_out_of_the_tunnel() {
    if !in_netns("a_hostile_local_network_takes_nothing_out_of_the_tunnel") {
        return;
    }
    ip("link set lo up");
    // An access point that hands out public addresses, pushes routes to
    // others and to the mesh, and also has a private subnet.
    underlay_with_gateway("phys0", "phys0p", 1, "192.0.2.1", "2001:db8:1::1");
    ip("route add default via 192.0.2.1 dev phys0");
    ip("-6 route add default via 2001:db8:1::1 dev phys0");
    ip("addr add 192.168.1.20/24 dev phys0");
    ip("-6 addr add fd99::20/64 dev phys0 nodad");
    ip("route add 198.51.100.0/24 via 192.0.2.1 dev phys0");
    ip("route add 203.0.113.9/32 via 192.0.2.1 dev phys0");
    ip("route add 10.77.0.128/25 via 192.0.2.1 dev phys0");
    ip("-6 route add 2001:db8:bad::/48 via 2001:db8:1::1 dev phys0");
    let public = [
        "192.0.2.77",
        "198.51.100.7",
        "203.0.113.9",
        "2001:db8:1::77",
        "2001:db8:bad::7",
        "9.9.9.9",
    ];
    let lan = ["192.168.1.1", "fd99::1"];

    let tun = Tun::create(&TunConfig::default().name("guard%d").offload(false)).unwrap();
    let (interface, mut queues) = tun.into_parts();
    let mut queue = queues.pop().unwrap();
    let full = config()
        .route("0.0.0.0/0".parse().unwrap())
        .route("::/0".parse().unwrap());
    let link =
        async_io::block_on(LinkSetup::apply(&interface, &full, journal("guard-link"))).unwrap();
    let bypass_config = SocketBypassConfig::default();
    let bypass = async_io::block_on(SocketBypass::new(
        &interface,
        &bypass_config,
        journal("guard-bypass"),
    ))
    .unwrap();
    // Without the guard the access point gets what it claimed.
    all_through("phys0", &public[..5]);
    all_through("phys0", &["10.77.0.200"]);

    let mesh = RouteGuardConfig::default()
        .tunnel("10.77.0.0/24".parse().unwrap())
        .tunnel("fd77::/64".parse().unwrap());
    let private = mesh.clone().private_direct();
    let journal = journal("guard");
    let mut guard = async_io::block_on(RouteGuard::new(
        &interface,
        private.clone(),
        journal.clone(),
    ))
    .unwrap();
    all_through(interface.name(), &public);
    all_through(interface.name(), &["10.77.0.200", "fd77::9", "10.1.2.3"]);
    all_through("phys0", &lan);
    let mark = bypass_config.firewall_mark().get();
    all_through(
        "phys0",
        &[
            &format!("198.51.100.7 mark {mark:#x}"),
            &format!("192.0.2.77 mark {mark:#x}"),
            // A socket bound to the interface, as a DHCP client's is.
            "192.0.2.1 oif phys0",
            "fe80::1 oif phys0",
        ],
    );

    // Real datagrams, to an address the access point claims as its own.
    let phys0 = capture("phys0p");
    let claimed: IpAddr = "198.51.100.7".parse().unwrap();
    let plain = UdpSocket::bind("0.0.0.0:0").unwrap();
    plain.send_to(b"plain", (claimed, 9)).unwrap();
    assert!(tunneled(&mut queue, claimed, b"plain"));
    assert_eq!(captured(&phys0, claimed, b"plain"), None);

    // Access to the local network off, and on again.
    async_io::block_on(guard.update(mesh)).unwrap();
    all_through(interface.name(), &public);
    all_through(interface.name(), &lan);
    assert!(!async_io::block_on(guard.refresh()).unwrap());
    async_io::block_on(guard.update(private.clone())).unwrap();
    all_through("phys0", &lan);
    let rules = guard_rules(&private);
    assert_eq!(rules, 2 + 6 + 2);

    async_io::block_on(guard.cleanup()).unwrap();
    assert_eq!(guard_rules(&private), 0);
    assert!(!journal.path().exists());
    all_through("phys0", &public[..5]);

    // Crash: the next start replaces what was left; `recover` removes it.
    for _ in 0..2 {
        let crashed = async_io::block_on(RouteGuard::new(
            &interface,
            private.clone(),
            journal.clone(),
        ))
        .unwrap();
        std::mem::forget(crashed);
        assert_eq!(guard_rules(&private), rules);
    }
    async_io::block_on(RouteGuard::recover(&journal)).unwrap();
    assert_eq!(guard_rules(&private), 0);
    assert_eq!(table_routes(false, private.routing_table()), "");
    assert_eq!(table_routes(true, private.routing_table()), "");
    assert!(!journal.path().exists());

    async_io::block_on(bypass.cleanup()).unwrap();
    async_io::block_on(link.cleanup()).unwrap();
}

/// `net.ipv4.conf.<scope>.rp_filter` in this namespace.
fn rp_filter(scope: &str) -> u8 {
    std::fs::read_to_string(format!("/proc/sys/net/ipv4/conf/{scope}/rp_filter"))
        .unwrap()
        .trim()
        .parse()
        .unwrap()
}

fn set_rp_filter(scope: &str, value: u8) {
    std::fs::write(
        format!("/proc/sys/net/ipv4/conf/{scope}/rp_filter"),
        format!("{value}\n"),
    )
    .unwrap();
}

/// MAC address `phys0` gets in the reverse path tests.
const PHYS0_MAC: [u8; 6] = [0x02, 0, 0, 0, 0x10, 0x01];

/// A UDP datagram from `source` to `socket`'s port on `192.0.2.2`, sent
/// from the far end of the underlay (`phys0p`) as if a peer answered, so
/// it enters the host on `phys0`. Whether `socket` gets it within half a
/// second.
fn reply_arrives(socket: &UdpSocket, source: Ipv4Addr, marker: &[u8]) -> bool {
    use std::os::fd::AsRawFd;
    let port = socket.local_addr().unwrap().port();
    let mut packet = Vec::new();
    let total = u16::try_from(20 + 8 + marker.len()).unwrap();
    packet.extend_from_slice(&[0x45, 0]);
    packet.extend_from_slice(&total.to_be_bytes());
    packet.extend_from_slice(&[0, 0, 0x40, 0, 64, 17, 0, 0]);
    packet.extend_from_slice(&source.octets());
    packet.extend_from_slice(&[192, 0, 2, 2]);
    let sum = packet
        .chunks(2)
        .map(|word| u32::from(u16::from_be_bytes([word[0], word[1]])))
        .sum::<u32>();
    let folded = (sum & 0xffff) + (sum >> 16);
    let checksum = !u16::try_from((folded & 0xffff) + (folded >> 16)).unwrap();
    packet[10..12].copy_from_slice(&checksum.to_be_bytes());
    packet.extend_from_slice(&9u16.to_be_bytes());
    packet.extend_from_slice(&port.to_be_bytes());
    packet.extend_from_slice(&u16::try_from(8 + marker.len()).unwrap().to_be_bytes());
    // A zero UDP checksum means "none" over IPv4.
    packet.extend_from_slice(&[0, 0]);
    packet.extend_from_slice(marker);

    let sender = capture("phys0p");
    // SAFETY: an all-zero `sockaddr_ll` is valid; the fields set below
    // address `phys0`'s MAC through `phys0p`.
    let mut address: libc::sockaddr_ll = unsafe { std::mem::zeroed() };
    address.sll_family = u16::try_from(libc::AF_PACKET).unwrap();
    address.sll_protocol = u16::try_from(libc::ETH_P_IP).unwrap().to_be();
    address.sll_ifindex = i32::try_from(Interface::by_name("phys0p").unwrap().index()).unwrap();
    address.sll_halen = 6;
    address.sll_addr[..6].copy_from_slice(&PHYS0_MAC);
    // SAFETY: `packet` and `address` are live for the call with the given
    // lengths.
    let sent = unsafe {
        libc::sendto(
            sender.as_raw_fd(),
            packet.as_ptr().cast(),
            packet.len(),
            0,
            (&raw const address).cast(),
            u32::try_from(size_of::<libc::sockaddr_ll>()).unwrap(),
        )
    };
    assert_eq!(
        usize::try_from(sent).ok(),
        Some(packet.len()),
        "{}",
        std::io::Error::last_os_error()
    );
    socket
        .set_read_timeout(Some(Duration::from_millis(500)))
        .unwrap();
    let mut buffer = [0u8; 256];
    let deadline = std::time::Instant::now() + Duration::from_millis(500);
    while std::time::Instant::now() < deadline {
        if let Ok((len, from)) = socket.recv_from(&mut buffer)
            && from.ip() == IpAddr::V4(source)
            && buffer[..len] == *marker
        {
            return true;
        }
    }
    false
}

#[test]
fn strict_reverse_path_filtering_is_loosened_on_request() {
    if !in_netns("strict_reverse_path_filtering_is_loosened_on_request") {
        return;
    }
    ip("link set lo up");
    ip(&format!(
        "link add phys0 address {} type veth peer name phys0p",
        PHYS0_MAC.map(|byte| format!("{byte:02x}")).join(":")
    ));
    ip("addr add 192.0.2.2/24 dev phys0");
    ip("-6 addr add 2001:db8:1::2/64 dev phys0 nodad");
    ip("link set phys0 up");
    ip("link set phys0p address 02:00:00:00:00:01");
    ip("link set phys0p up");
    ip("neigh replace 192.0.2.1 lladdr 02:00:00:00:00:01 dev phys0");
    ip("route add default via 192.0.2.1 dev phys0");

    let tun = Tun::create(&TunConfig::default().name("exit%d").offload(false)).unwrap();
    let (interface, _queues) = tun.into_parts();
    let full = config().route("0.0.0.0/0".parse().unwrap());
    let link = async_io::block_on(LinkSetup::apply(&interface, &full, journal("rp-full"))).unwrap();
    let peer = Ipv4Addr::new(198, 51, 100, 7);
    let journal = journal("rp-filter");
    let socket = UdpSocket::bind("0.0.0.0:0").unwrap();

    // Strict filtering, not asked to loosen it: the bypass leaves it
    // alone and the peer's reply is dropped.
    set_rp_filter("all", 1);
    set_rp_filter("phys0", 0);
    let plain = SocketBypassConfig::default();
    assert!(!plain.loosens_rp_filter());
    let bypass =
        async_io::block_on(SocketBypass::new(&interface, &plain, journal.clone())).unwrap();
    bypass.apply(&socket).unwrap();
    assert_eq!(rp_filter("all"), 1);
    assert!(
        !std::fs::read_to_string(journal.path())
            .unwrap()
            .contains("rp-filter")
    );
    assert!(!reply_arrives(&socket, peer, b"strict"));
    async_io::block_on(bypass.cleanup()).unwrap();

    // Asked: the strict `all` switch goes loose (the interface's own,
    // disabled, stays), the reply arrives, cleanup puts it back.
    let loosen = SocketBypassConfig::default().loosen_rp_filter(true);
    let bypass =
        async_io::block_on(SocketBypass::new(&interface, &loosen, journal.clone())).unwrap();
    bypass.apply(&socket).unwrap();
    assert_eq!((rp_filter("all"), rp_filter("phys0")), (2, 0));
    assert!(
        std::fs::read_to_string(journal.path())
            .unwrap()
            .contains("rp-filter all 1")
    );
    assert!(reply_arrives(&socket, peer, b"loose"));
    async_io::block_on(bypass.cleanup()).unwrap();
    assert_eq!(rp_filter("all"), 1);
    assert!(!journal.path().exists());

    // The interface's own strict switch, after a crash: the next start
    // restores and loosens again, `recover` alone restores.
    set_rp_filter("all", 0);
    set_rp_filter("phys0", 1);
    let crashed =
        async_io::block_on(SocketBypass::new(&interface, &loosen, journal.clone())).unwrap();
    std::mem::forget(crashed);
    assert_eq!((rp_filter("all"), rp_filter("phys0")), (0, 2));
    let again =
        async_io::block_on(SocketBypass::new(&interface, &loosen, journal.clone())).unwrap();
    assert_eq!((rp_filter("all"), rp_filter("phys0")), (0, 2));
    std::mem::forget(again);
    async_io::block_on(SocketBypass::recover(&journal)).unwrap();
    assert_eq!((rp_filter("all"), rp_filter("phys0")), (0, 1));
    assert!(!journal.path().exists());

    // A switch changed by someone else meanwhile is left as they set it.
    let bypass =
        async_io::block_on(SocketBypass::new(&interface, &loosen, journal.clone())).unwrap();
    set_rp_filter("phys0", 0);
    async_io::block_on(bypass.cleanup()).unwrap();
    assert_eq!(rp_filter("phys0"), 0);

    // Already loose or disabled: nothing to do, nothing journaled.
    set_rp_filter("all", 2);
    set_rp_filter("phys0", 1);
    let bypass =
        async_io::block_on(SocketBypass::new(&interface, &loosen, journal.clone())).unwrap();
    assert_eq!((rp_filter("all"), rp_filter("phys0")), (2, 1));
    assert!(
        !std::fs::read_to_string(journal.path())
            .unwrap()
            .contains("rp-filter")
    );
    async_io::block_on(bypass.cleanup()).unwrap();
    assert_eq!((rp_filter("all"), rp_filter("phys0")), (2, 1));

    async_io::block_on(link.cleanup()).unwrap();
}

#[test]
fn monitor_reports_route_changes() {
    if !in_netns("monitor_reports_route_changes") {
        return;
    }
    underlay("phys0", "phys0p", "192.0.2.2/24", "2001:db8:1::2/64");
    let mut monitor = NetworkMonitor::new().unwrap();
    let changer = std::thread::spawn(|| {
        std::thread::sleep(Duration::from_millis(100));
        ip("route add default via 192.0.2.1 dev phys0");
    });
    let seen = async_io::block_on(futures_lite_timeout(
        monitor.changed(),
        Duration::from_secs(5),
    ));
    assert!(matches!(seen, Some(Ok(()))), "no change reported");
    changer.join().unwrap();
    // Nothing else happens: the burst was drained.
    let quiet = async_io::block_on(futures_lite_timeout(
        monitor.changed(),
        Duration::from_millis(300),
    ));
    assert!(quiet.is_none(), "a second, unexpected change");
}

/// Loopback up; `phys0` (MTU 1400) with private and global IPv4, a stable
/// IPv6 address the kernel derives temporary addresses from and a
/// deprecated one; `down0`, down, with an address.
fn multi_homed_host() {
    ip("link set lo up");
    ip("link add phys0 type veth peer name phys0p");
    std::fs::write("/proc/sys/net/ipv6/conf/phys0/use_tempaddr", "2").unwrap();
    ip("link set phys0 mtu 1400");
    ip("link set phys0 up");
    ip("link set phys0p up");
    ip("addr add 10.0.2.2/24 dev phys0");
    ip("addr add 198.51.100.9/25 dev phys0");
    ip("-6 addr add 2001:db8:1::5/64 dev phys0 mngtmpaddr nodad");
    ip("-6 addr add 2001:db8:1::99/64 dev phys0 nodad preferred_lft 0");
    ip("link add down0 type veth peer name down0p");
    ip("addr add 203.0.113.5/24 dev down0");
}

/// Snapshots until no address of `phys0` is in duplicate address
/// detection (one probe, about a second).
fn settled_snapshot() -> NetworkInterfaces {
    for _ in 0..50 {
        let interfaces = NetworkInterfaces::snapshot().unwrap();
        let busy = interfaces
            .by_name("phys0")
            .unwrap()
            .addresses()
            .iter()
            .any(InterfaceAddress::is_tentative);
        if !busy {
            return interfaces;
        }
        std::thread::sleep(Duration::from_millis(100));
    }
    panic!("duplicate address detection did not finish");
}

/// The address `ip` of `interface` in `interfaces`.
fn address_of<'a>(
    interfaces: &'a NetworkInterfaces,
    interface: &str,
    ip: &str,
) -> &'a InterfaceAddress {
    interfaces
        .by_name(interface)
        .unwrap()
        .addresses()
        .iter()
        .find(|address| address.ip().to_string() == ip)
        .unwrap()
}

/// The endpoint candidates of the settled `multi_homed_host`: global
/// first (stable before temporary), then private; never the loopback,
/// deprecated, down or own tunnel addresses.
fn check_candidates(settled: &NetworkInterfaces) {
    let temporary: Vec<String> = settled
        .by_name("phys0")
        .unwrap()
        .addresses()
        .iter()
        .filter(|address| address.is_temporary())
        .map(|address| address.ip().to_string())
        .collect();
    assert!(
        !temporary.is_empty(),
        "the kernel made no temporary address"
    );

    let sorted = |mut ips: Vec<String>| {
        ips.sort();
        ips
    };
    let all = candidate_ips(settled, CandidateFilter::default());
    let stable_global = sorted(vec![
        "198.51.100.9".to_owned(),
        "2001:db8:1::5".to_owned(),
        "2001:db8:1::77".to_owned(),
    ]);
    assert_eq!(sorted(all[..3].to_vec()), stable_global, "{all:?}");
    assert_eq!(
        sorted(all[3..all.len() - 1].to_vec()),
        sorted(temporary),
        "{all:?}"
    );
    assert_eq!(all.last().unwrap(), "10.0.2.2");

    let stable = candidate_ips(settled, CandidateFilter::default().temporary(false));
    assert_eq!(stable.len(), 4, "{stable:?}");
    assert_eq!(stable.last().unwrap(), "10.0.2.2");
    let linked =
        settled.endpoint_candidates(CandidateFilter::default().ipv4(false).link_local(true));
    let link_local = linked.last().unwrap();
    assert!(link_local.address().is_link_local());
    assert_eq!(
        link_local.scope_id(),
        settled.by_name("phys0").unwrap().index()
    );
}

/// The candidate endpoint addresses of `interfaces` under `filter`.
fn candidate_ips(interfaces: &NetworkInterfaces, filter: CandidateFilter) -> Vec<String> {
    interfaces
        .endpoint_candidates(filter)
        .iter()
        .map(|candidate| candidate.ip().to_string())
        .collect()
}

#[test]
fn interfaces_list_states_addresses_and_candidates() {
    if !in_netns("interfaces_list_states_addresses_and_candidates") {
        return;
    }
    multi_homed_host();

    let tun = Tun::create(&TunConfig::default().name("own%d")).unwrap();
    let own = tun.interface().clone();
    let link = async_io::block_on(LinkSetup::apply(
        &own,
        &LinkConfig::default().address("100.64.0.7/32".parse().unwrap()),
        journal("interfaces"),
    ))
    .unwrap();

    // Still in duplicate address detection: tentative.
    ip("-6 addr add 2001:db8:1::77/64 dev phys0");
    let interfaces = NetworkInterfaces::snapshot().unwrap();
    let phys = interfaces.by_name("phys0").unwrap();
    assert!(address_of(&interfaces, "phys0", "2001:db8:1::77").is_tentative());

    let lo = interfaces.by_name("lo").unwrap();
    assert!(lo.is_loopback() && lo.is_up());
    assert!(
        lo.addresses()
            .iter()
            .any(|address| address.scope() == AddressScope::Loopback)
    );

    assert!(phys.is_up() && phys.is_running());
    assert!(!phys.is_loopback() && !phys.is_point_to_point() && !phys.is_wireless());
    assert!(!phys.is_istmo_tunnel());
    assert_eq!(phys.mtu(), 1400);
    assert_eq!(phys.interface(), &Interface::by_name("phys0").unwrap());
    let prefixes: Vec<String> = phys
        .addresses()
        .iter()
        .map(|address| address.prefix().to_string())
        .collect();
    for expected in [
        "10.0.2.2/24",
        "198.51.100.9/25",
        "2001:db8:1::5/64",
        "2001:db8:1::99/64",
    ] {
        assert!(
            prefixes.iter().any(|p| p == expected),
            "{expected} in {prefixes:?}"
        );
    }
    let deprecated = address_of(&interfaces, "phys0", "2001:db8:1::99");
    assert!(deprecated.is_deprecated() && !deprecated.is_temporary());
    assert!(
        phys.addresses()
            .iter()
            .any(|address| address.is_link_local() && address.prefix().prefix_len() == 64)
    );

    let down = interfaces.by_name("down0").unwrap();
    assert!(!down.is_up() && !down.is_running());

    let tunnel = interfaces.by_index(own.index()).unwrap();
    assert!(tunnel.is_istmo_tunnel() && tunnel.is_point_to_point());
    assert_eq!(tunnel.mtu(), tun.mtu());
    assert_eq!(tunnel.addresses()[0].prefix().to_string(), "100.64.0.7/32");

    check_candidates(&settled_snapshot());

    // The tunnel is gone with its queues, and is no longer ours.
    async_io::block_on(link.cleanup()).unwrap();
    let index = own.index();
    drop(tun);
    let after = NetworkInterfaces::snapshot().unwrap();
    assert!(
        after
            .by_index(index)
            .is_none_or(|interface| !interface.is_istmo_tunnel())
    );
}
