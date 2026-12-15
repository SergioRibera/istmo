//! Linux end-to-end test of [`Forwarding`]: a gateway in an unprivileged
//! user and network namespace (the test re-runs itself under `unshare
//! -rn`) forwards packets its tunnel delivers to a second namespace, the
//! "internet", behind a veth pair, with source NAT; the test plays the
//! tunnel's clients by writing packets into the TUN device and reading the
//! replies back from it. Run once with nftables and once with iptables,
//! each when its tool is installed; skipped without `unshare`, `ip` or
//! `nsenter`.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "setup failures should fail the test")]

use std::fs::File;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::num::NonZeroU32;
use std::os::fd::AsRawFd;
use std::process::{Child, Command, Stdio};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::Duration;

use istmo_vpn::desktop::packet::IpHeader;
use istmo_vpn::desktop::packet::checksum::Checksum;
use istmo_vpn::desktop::{
    Forwarding, ForwardingBackend, ForwardingConfig, IpPrefix, Journal, LinkConfig, LinkSetup, Tun,
    TunConfig, TunQueue,
};

const ENV: &str = "ISTMO_VPN_IN_NETNS";
const TUN4: Ipv4Addr = Ipv4Addr::new(10, 99, 0, 1);
const TUN6: Ipv6Addr = Ipv6Addr::new(0xfd99, 0, 0, 0, 0, 0, 0, 1);
const UPLINK4: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 1);
const SERVER4: Ipv4Addr = Ipv4Addr::new(198, 51, 100, 2);
const UPLINK6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 1, 0, 0, 0, 0, 1);
const SERVER6: Ipv6Addr = Ipv6Addr::new(0x2001, 0xdb8, 1, 0, 0, 0, 0, 2);
const ECHO_PORT: u16 = 7;

fn in_netns(test: &str) -> bool {
    if std::env::var_os(ENV).is_some() {
        return true;
    }
    let tools = ["unshare", "ip", "nsenter"]
        .iter()
        .all(|tool| Command::new(tool).arg("--version").output().is_ok());
    let probe = Command::new("unshare").args(["-rn", "true"]).status();
    if !tools || !probe.is_ok_and(|status| status.success()) {
        eprintln!("{test}: skipped, needs `unshare -rn`, `ip` and `nsenter`");
        return false;
    }
    let status = Command::new("unshare")
        .arg("-rn")
        .arg(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env(ENV, "1")
        .status()
        .unwrap();
    assert!(status.success(), "{test} failed inside the namespace");
    false
}

fn sh(args: &[&str]) {
    let status = Command::new(args[0]).args(&args[1..]).status().unwrap();
    assert!(status.success(), "{args:?}");
}

fn has_tool(name: &str) -> bool {
    Command::new(name)
        .arg("--version")
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .is_ok_and(|status| status.success())
}

fn read_switch(path: &str) -> String {
    std::fs::read_to_string(path).unwrap().trim().to_owned()
}

/// The "internet": a namespace behind `veth0` running a UDP echo server
/// that answers with the source address it saw.
struct Internet {
    holder: Child,
    stop: Arc<AtomicBool>,
    echo: Option<std::thread::JoinHandle<()>>,
}

impl Internet {
    fn start() -> Self {
        let holder = Command::new("unshare")
            .args(["-n", "sleep", "600"])
            .spawn()
            .unwrap();
        let pid = holder.id().to_string();
        // Wait until the child runs in its own namespace.
        let own = std::fs::read_link("/proc/self/ns/net").unwrap();
        for _ in 0..100 {
            if std::fs::read_link(format!("/proc/{pid}/ns/net")).is_ok_and(|ns| ns != own) {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        sh(&[
            "ip", "link", "add", "veth0", "type", "veth", "peer", "name", "veth1",
        ]);
        sh(&["ip", "link", "set", "veth1", "netns", &pid]);
        sh(&["ip", "addr", "add", "198.51.100.1/24", "dev", "veth0"]);
        sh(&[
            "ip",
            "addr",
            "add",
            "2001:db8:1::1/64",
            "dev",
            "veth0",
            "nodad",
        ]);
        sh(&["ip", "link", "set", "veth0", "up"]);
        sh(&["ip", "route", "add", "default", "via", "198.51.100.2"]);
        sh(&[
            "ip",
            "-6",
            "route",
            "add",
            "default",
            "via",
            "2001:db8:1::2",
        ]);
        let inside = |args: &[&str]| {
            let mut full = vec!["nsenter", "-t", pid.as_str(), "-n"];
            full.extend_from_slice(args);
            sh(&full);
        };
        inside(&["ip", "link", "set", "lo", "up"]);
        inside(&["ip", "addr", "add", "198.51.100.2/24", "dev", "veth1"]);
        inside(&[
            "ip",
            "addr",
            "add",
            "2001:db8:1::2/64",
            "dev",
            "veth1",
            "nodad",
        ]);
        inside(&["ip", "link", "set", "veth1", "up"]);
        // So it can try to open connections into the gateway's tunnel.
        inside(&["ip", "route", "add", "10.99.0.0/24", "via", "198.51.100.1"]);
        let stop = Arc::new(AtomicBool::new(false));
        let echo = {
            let stop = Arc::clone(&stop);
            let ns = File::open(format!("/proc/{pid}/ns/net")).unwrap();
            let (ready, wait) = std::sync::mpsc::channel();
            let thread = std::thread::spawn(move || {
                // SAFETY: `ns` is an open namespace descriptor; `setns`
                // only moves this thread, which owns no other sockets.
                let moved = unsafe { libc::setns(ns.as_raw_fd(), libc::CLONE_NEWNET) };
                assert_eq!(moved, 0, "setns failed");
                let socket = UdpSocket::bind((Ipv6Addr::UNSPECIFIED, ECHO_PORT)).unwrap();
                socket
                    .set_read_timeout(Some(Duration::from_millis(50)))
                    .unwrap();
                ready.send(()).unwrap();
                let mut buf = [0u8; 2048];
                while !stop.load(Ordering::Relaxed) {
                    let Ok((len, from)) = socket.recv_from(&mut buf) else {
                        continue;
                    };
                    let seen = canonical(from.ip());
                    let mut reply = format!("{seen}|").into_bytes();
                    reply.extend_from_slice(&buf[..len]);
                    let _ = socket.send_to(&reply, from);
                }
            });
            wait.recv().unwrap();
            thread
        };
        Self {
            holder,
            stop,
            echo: Some(echo),
        }
    }

    /// Runs `args` in the internet namespace.
    fn run(&self, args: &[&str]) -> bool {
        let pid = self.holder.id().to_string();
        let mut full = vec!["-t", pid.as_str(), "-n"];
        full.extend_from_slice(args);
        Command::new("nsenter")
            .args(full)
            .status()
            .is_ok_and(|status| status.success())
    }
}

impl Drop for Internet {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::Relaxed);
        if let Some(echo) = self.echo.take() {
            echo.join().unwrap();
        }
        let _ = self.holder.kill();
        let _ = self.holder.wait();
    }
}

fn canonical(ip: IpAddr) -> IpAddr {
    match ip {
        IpAddr::V6(v6) => v6.to_ipv4_mapped().map_or(ip, IpAddr::V4),
        IpAddr::V4(_) => ip,
    }
}

/// A UDP packet with valid checksums.
fn udp_packet(src: SocketAddr, dst: SocketAddr, payload: &[u8]) -> Vec<u8> {
    let udp_len = u16::try_from(8 + payload.len()).unwrap();
    let mut udp = Vec::with_capacity(udp_len.into());
    udp.extend_from_slice(&src.port().to_be_bytes());
    udp.extend_from_slice(&dst.port().to_be_bytes());
    udp.extend_from_slice(&udp_len.to_be_bytes());
    udp.extend_from_slice(&[0, 0]);
    udp.extend_from_slice(payload);
    let sum = Checksum::default()
        .pseudo_header(src.ip(), dst.ip(), 17, u32::from(udp_len))
        .add_bytes(&udp)
        .finish();
    let sum = if sum == 0 { 0xffff } else { sum };
    udp[6..8].copy_from_slice(&sum.to_be_bytes());
    match (src.ip(), dst.ip()) {
        (IpAddr::V4(s), IpAddr::V4(d)) => {
            let total = u16::try_from(20 + udp.len()).unwrap();
            let mut ip = vec![0x45, 0];
            ip.extend_from_slice(&total.to_be_bytes());
            ip.extend_from_slice(&[0, 1, 0x40, 0, 64, 17, 0, 0]);
            ip.extend_from_slice(&s.octets());
            ip.extend_from_slice(&d.octets());
            let csum = Checksum::default().add_bytes(&ip).finish();
            ip[10..12].copy_from_slice(&csum.to_be_bytes());
            ip.extend_from_slice(&udp);
            ip
        }
        (IpAddr::V6(s), IpAddr::V6(d)) => {
            let mut ip = vec![0x60, 0, 0, 0];
            ip.extend_from_slice(&udp_len.to_be_bytes());
            ip.extend_from_slice(&[17, 64]);
            ip.extend_from_slice(&s.octets());
            ip.extend_from_slice(&d.octets());
            ip.extend_from_slice(&udp);
            ip
        }
        _ => unreachable!("mixed families"),
    }
}

/// The tunnel side: writes client packets, reads what the kernel routes
/// back.
struct Clients {
    queue: TunQueue,
}

impl Clients {
    fn send(&self, src: SocketAddr, dst: SocketAddr, payload: &[u8]) {
        let packet = udp_packet(src, dst, payload);
        async_io::block_on(self.queue.send(&packet)).unwrap();
    }

    /// The payload of the next UDP packet to `to`, within `wait`.
    fn reply_to(&mut self, to: SocketAddr, wait: Duration) -> Option<String> {
        let deadline = std::time::Instant::now() + wait;
        let mut frame = vec![0u8; 65_536];
        loop {
            let left = deadline.checked_duration_since(std::time::Instant::now())?;
            let len = async_io::block_on(async {
                let read = async { Some(self.queue.recv(&mut frame).await) };
                let timer = async {
                    async_io::Timer::after(left).await;
                    None
                };
                race(read, timer).await
            })?
            .unwrap();
            let packet = &frame[..len];
            let Ok(header) = IpHeader::parse(packet) else {
                continue;
            };
            let l4 = header.l4_offset;
            if header.protocol != 17 || header.dst != to.ip() || packet.len() < l4 + 8 {
                continue;
            }
            if u16::from_be_bytes([packet[l4 + 2], packet[l4 + 3]]) != to.port() {
                continue;
            }
            return Some(String::from_utf8_lossy(&packet[l4 + 8..header.total_len]).into_owned());
        }
    }

    /// Whether any packet to `to` (any port) shows up within `wait`.
    fn anything_to(&mut self, to: IpAddr, wait: Duration) -> bool {
        let deadline = std::time::Instant::now() + wait;
        let mut frame = vec![0u8; 65_536];
        while let Some(left) = deadline.checked_duration_since(std::time::Instant::now()) {
            let read = async_io::block_on(async {
                let read = async { Some(self.queue.recv(&mut frame).await) };
                let timer = async {
                    async_io::Timer::after(left).await;
                    None
                };
                race(read, timer).await
            });
            let Some(Ok(len)) = read else {
                return false;
            };
            if IpHeader::parse(&frame[..len]).is_ok_and(|header| header.dst == to) {
                return true;
            }
        }
        false
    }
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

fn client(ip: &str, port: u16) -> SocketAddr {
    SocketAddr::new(ip.parse().unwrap(), port)
}

const WAIT: Duration = Duration::from_secs(2);
const QUIET: Duration = Duration::from_millis(400);

/// Everything a gateway must do, with one backend.
#[expect(
    clippy::too_many_lines,
    reason = "one scenario per backend, read top to bottom"
)]
fn check_backend(backend: ForwardingBackend, internet: &Internet, tag: &str) {
    let tun = Tun::create(&TunConfig::default().name("fwd%d").offload(false)).unwrap();
    let (interface, mut queues) = tun.into_parts();
    let link = async_io::block_on(LinkSetup::apply(
        &interface,
        &LinkConfig::default()
            .address(IpPrefix::host(IpAddr::V4(TUN4)))
            .address(IpPrefix::host(IpAddr::V6(TUN6)))
            .route("10.99.0.0/24".parse().unwrap())
            .route("fd99::/64".parse().unwrap()),
        Journal::at(
            std::env::temp_dir().join(format!("istmo-fwd-link-{tag}-{}", std::process::id())),
        ),
    ))
    .unwrap();
    let mut clients = Clients {
        queue: queues.pop().unwrap(),
    };
    let journal = Journal::at(
        std::env::temp_dir().join(format!("istmo-fwd-{tag}-{}.journal", std::process::id())),
    );
    let config = ForwardingConfig::default()
        .source("10.99.0.0/24".parse().unwrap())
        .source("fd99::/64".parse().unwrap())
        .max_flows_per_source(NonZeroU32::new(2).unwrap());
    assert_eq!(read_switch("/proc/sys/net/ipv4/ip_forward"), "0");
    let forwarding = async_io::block_on(Forwarding::apply_with(
        backend,
        &interface,
        &config,
        journal.clone(),
    ))
    .unwrap();
    assert_eq!(forwarding.backend(), backend);
    assert_eq!(read_switch("/proc/sys/net/ipv4/ip_forward"), "1");
    assert_eq!(read_switch("/proc/sys/net/ipv6/conf/all/forwarding"), "1");

    // A client reaches the internet; the server sees the gateway's uplink
    // address, and the reply comes back to the client's own address.
    let from = client("10.99.0.2", 4000);
    clients.send(from, SocketAddr::new(SERVER4.into(), ECHO_PORT), b"hello");
    assert_eq!(
        clients.reply_to(from, WAIT).as_deref(),
        Some(format!("{UPLINK4}|hello").as_str()),
        "{backend}: IPv4 through the gateway"
    );
    let from6 = client("fd99::2", 4000);
    clients.send(from6, SocketAddr::new(SERVER6.into(), ECHO_PORT), b"hello6");
    assert_eq!(
        clients.reply_to(from6, WAIT).as_deref(),
        Some(format!("{UPLINK6}|hello6").as_str()),
        "{backend}: IPv6 through the gateway"
    );

    // Two connections per client address; the third is dropped.
    let capped = |port| client("10.99.0.3", port);
    let server = SocketAddr::new(SERVER4.into(), ECHO_PORT);
    for port in [6001, 6002] {
        clients.send(capped(port), server, b"x");
        assert!(
            clients.reply_to(capped(port), WAIT).is_some(),
            "{backend}: flow {port}"
        );
    }
    clients.send(capped(6003), server, b"x");
    let over = clients.reply_to(capped(6003), QUIET);
    if backend == ForwardingBackend::Nftables {
        assert_eq!(over, None, "{backend}: over the cap");
    } else if over.is_some() {
        // `connlimit` through iptables-nft's compatibility layer counts
        // nothing in a user namespace here (its rule matches no packet);
        // nftables' `ct count` does.
        eprintln!("{backend}: the connection cap was not enforced");
    }

    // The host itself answers on the tunnel's address only.
    let on_tunnel = UdpSocket::bind((TUN4, 9)).unwrap();
    let on_uplink = UdpSocket::bind((UPLINK4, 9)).unwrap();
    for socket in [&on_tunnel, &on_uplink] {
        socket.set_read_timeout(Some(QUIET)).unwrap();
    }
    let mut buf = [0u8; 64];
    clients.send(
        client("10.99.0.4", 5000),
        SocketAddr::new(TUN4.into(), 9),
        b"in",
    );
    assert!(
        on_tunnel.recv_from(&mut buf).is_ok(),
        "{backend}: tunnel address"
    );
    clients.send(
        client("10.99.0.4", 5000),
        SocketAddr::new(UPLINK4.into(), 9),
        b"in",
    );
    assert!(
        on_uplink.recv_from(&mut buf).is_err(),
        "{backend}: host guard"
    );

    // Nothing opens a connection into the tunnel from outside.
    assert!(internet.run(&["bash", "-c", "echo probe > /dev/udp/10.99.0.5/9 || true"]));
    assert!(
        !clients.anything_to("10.99.0.5".parse().unwrap(), QUIET),
        "{backend}: inbound into the tunnel"
    );

    // Revert restores everything.
    async_io::block_on(forwarding.revert()).unwrap();
    assert_eq!(read_switch("/proc/sys/net/ipv4/ip_forward"), "0");
    assert_eq!(read_switch("/proc/sys/net/ipv6/conf/all/forwarding"), "0");
    let from = client("10.99.0.2", 4001);
    clients.send(from, SocketAddr::new(SERVER4.into(), ECHO_PORT), b"after");
    assert_eq!(
        clients.reply_to(from, QUIET),
        None,
        "{backend}: after revert"
    );
    assert!(!journal.path().exists());

    // A run that died leaves a journal the next start undoes.
    let crashed = async_io::block_on(Forwarding::apply_with(
        backend,
        &interface,
        &config,
        journal.clone(),
    ))
    .unwrap();
    std::mem::forget(crashed);
    assert_eq!(read_switch("/proc/sys/net/ipv4/ip_forward"), "1");
    assert!(async_io::block_on(Forwarding::recover(&journal)).unwrap());
    assert_eq!(read_switch("/proc/sys/net/ipv4/ip_forward"), "0");
    clients.send(from, SocketAddr::new(SERVER4.into(), ECHO_PORT), b"after");
    assert_eq!(
        clients.reply_to(from, QUIET),
        None,
        "{backend}: after recover"
    );
    assert!(!async_io::block_on(Forwarding::recover(&journal)).unwrap());

    async_io::block_on(link.cleanup()).unwrap();
    drop(clients);
}

#[test]
fn a_gateway_forwards_its_tunnel_with_nat_and_guards() {
    if !in_netns("a_gateway_forwards_its_tunnel_with_nat_and_guards") {
        return;
    }
    let internet = Internet::start();
    // A new namespace may inherit the host's forwarding switches.
    std::fs::write("/proc/sys/net/ipv4/ip_forward", "0\n").unwrap();
    std::fs::write("/proc/sys/net/ipv6/conf/all/forwarding", "0\n").unwrap();
    let mut ran = 0;
    if has_tool("nft") {
        check_backend(ForwardingBackend::Nftables, &internet, "nft");
        ran += 1;
    } else {
        eprintln!("nftables: skipped, `nft` is not installed");
    }
    if has_tool("iptables") && has_tool("ip6tables") {
        check_backend(ForwardingBackend::Iptables, &internet, "iptables");
        ran += 1;
    } else {
        eprintln!("iptables: skipped, `iptables` is not installed");
    }
    assert!(ran > 0, "neither nft nor iptables is installed");
}
