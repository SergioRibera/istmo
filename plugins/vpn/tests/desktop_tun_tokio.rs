//! Linux end-to-end tests of waiting for tunnel queues on a tokio runtime,
//! and a throughput comparison against `async-io`'s reactor. Each test
//! re-runs itself in an unprivileged user and network namespace
//! (`unshare -rn`); where user namespaces are unavailable it says so and
//! passes without running.
//!
//! A mirror task on a multi-thread tokio runtime reads every frame the
//! kernel routes into an offloading tunnel and writes it back with source
//! and destination addresses swapped (the checksums, partial or complete,
//! stay valid because the sums commute), GSO super-packets whole. A TCP
//! client on `10.78.0.1` connecting to `10.78.0.2:port` thus reaches a
//! listener on `10.78.0.1:port` through kernel → TUN → mirror task → TUN
//! → kernel, both ways.
//!
//! The comparison is ignored by default; run it optimized:
//!
//! ```sh
//! cargo test --release -p istmo-vpn --features tokio --test desktop_tun_tokio \
//!     -- --ignored --nocapture
//! ```
//!
//! `ISTMO_VPN_BENCH_BYTES` (default 8 GiB per run) and
//! `ISTMO_VPN_BENCH_RUNS` (default 10) size it.
#![cfg(target_os = "linux")]
#![expect(clippy::unwrap_used, reason = "setup failures should fail the test")]
#![expect(clippy::print_stderr, reason = "the comparison reports its numbers")]

use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
use std::process::Command;
use std::time::{Duration, Instant};

use istmo_vpn::desktop::packet::{IpHeader, VNET_HDR_LEN};
use istmo_vpn::desktop::{
    FrameFormat, IpPrefix, Journal, LinkConfig, LinkSetup, TokioTunQueue, Tun, TunConfig, TunQueue,
};

const ENV: &str = "ISTMO_VPN_IN_NETNS";
const LOCAL: Ipv4Addr = Ipv4Addr::new(10, 78, 0, 1);
const REMOTE: Ipv4Addr = Ipv4Addr::new(10, 78, 0, 2);
/// A frame: the virtio header and a 64 KiB super-packet.
const FRAME: usize = VNET_HDR_LEN + 65_535;

/// Runs `test` inside a fresh user and network namespace. Returns `true`
/// in the namespace (run the body), `false` in the parent (done).
fn in_netns(test: &str, ignored: bool) -> bool {
    if std::env::var_os(ENV).is_some() {
        return true;
    }
    let probe = Command::new("unshare").args(["-rn", "true"]).status();
    if !probe.is_ok_and(|status| status.success()) {
        eprintln!("{test}: skipped, `unshare -rn` is unavailable (no user namespaces)");
        return false;
    }
    let mut child = Command::new("unshare");
    child
        .arg("-rn")
        .arg(std::env::current_exe().unwrap())
        .args([test, "--exact", "--nocapture", "--test-threads=1"])
        .env(ENV, "1");
    if ignored {
        child.arg("--ignored");
    }
    assert!(
        child.status().unwrap().success(),
        "{test} failed inside the namespace"
    );
    false
}

/// Which reactor the mirror task waits on.
#[derive(Debug, Clone, Copy)]
enum Waiter {
    /// `TunReader::recv` / `TunWriter::send`: `async-io`'s reactor thread.
    AsyncIo,
    /// `TokioTunQueue`: the runtime's own I/O driver.
    Tokio,
}

/// Swaps the source and destination addresses of the packet after the
/// virtio header (ports stay: `LOCAL:a → REMOTE:b` comes back as
/// `REMOTE:a → LOCAL:b`, so a client and a listener on `LOCAL` talk).
fn mirror(frame: &mut [u8]) {
    let packet = &mut frame[VNET_HDR_LEN..];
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
}

/// Mirrors frames on `runtime` until it shuts down.
fn spawn_mirror(runtime: &tokio::runtime::Runtime, queue: TunQueue, waiter: Waiter) {
    assert_eq!(queue.frame_format(), FrameFormat::VirtioNet);
    match waiter {
        Waiter::AsyncIo => {
            let (mut reader, writer) = queue.split();
            runtime.spawn(async move {
                let mut frame = vec![0u8; FRAME];
                loop {
                    let len = reader.recv(&mut frame).await.unwrap();
                    mirror(&mut frame[..len]);
                    writer.send(&frame[..len]).await.unwrap();
                }
            });
        }
        Waiter::Tokio => {
            let _entered = runtime.enter();
            let (mut reader, writer) = TokioTunQueue::new(queue).unwrap().split();
            runtime.spawn(async move {
                let mut frame = vec![0u8; FRAME];
                loop {
                    let len = reader.recv(&mut frame).await.unwrap();
                    mirror(&mut frame[..len]);
                    writer.send(&frame[..len]).await.unwrap();
                }
            });
        }
    }
}

/// A configured offloading tunnel mirrored by a task on a fresh runtime.
struct Mirrored {
    runtime: Option<tokio::runtime::Runtime>,
    setup: Option<LinkSetup>,
}

impl Mirrored {
    fn start(waiter: Waiter) -> Self {
        let tun = Tun::create(&TunConfig::default().name("tokio%d")).unwrap();
        let (interface, mut queues) = tun.into_parts();
        let journal = Journal::at(
            std::env::temp_dir().join(format!("istmo-vpn-tokio-{}.journal", std::process::id())),
        );
        let config = LinkConfig::default()
            .address(IpPrefix::host(IpAddr::V4(LOCAL)))
            .route("10.78.0.0/24".parse().unwrap());
        let setup = async_io::block_on(LinkSetup::apply(&interface, &config, journal)).unwrap();
        // A default qdisc that splits GSO packets (`cake`) would hand the
        // TUN only MSS-sized packets.
        let status = Command::new("tc")
            .args([
                "qdisc",
                "replace",
                "dev",
                interface.name(),
                "root",
                "noqueue",
            ])
            .status()
            .unwrap();
        assert!(status.success(), "tc qdisc replace … noqueue");
        let runtime = tokio::runtime::Builder::new_multi_thread()
            .enable_io()
            .build()
            .unwrap();
        spawn_mirror(&runtime, queues.pop().unwrap(), waiter);
        Self {
            runtime: Some(runtime),
            setup: Some(setup),
        }
    }
}

impl Drop for Mirrored {
    fn drop(&mut self) {
        if let Some(runtime) = self.runtime.take() {
            runtime.shutdown_timeout(Duration::from_secs(1));
        }
        if let Some(setup) = self.setup.take() {
            async_io::block_on(setup.cleanup()).unwrap();
        }
    }
}

/// A TCP connection to itself through the mirror on `port` carrying
/// `bytes` bytes; returns how long the receiving side took to get them.
/// `verify` sums every byte on both sides, which costs more CPU than the
/// tunnel: on for correctness, off for throughput.
fn tcp_bulk(port: u16, bytes: usize, verify: bool) -> Duration {
    let listener = TcpListener::bind(SocketAddr::new(IpAddr::V4(LOCAL), port)).unwrap();
    let socket = socket2::Socket::new(socket2::Domain::IPV4, socket2::Type::STREAM, None).unwrap();
    // A source port other than `port`: the mirrored SYN must reach the
    // listener, not the connecting socket.
    socket
        .bind(&SocketAddr::new(IpAddr::V4(LOCAL), port + 500).into())
        .unwrap();
    socket
        .connect_timeout(
            &SocketAddr::new(IpAddr::V4(REMOTE), port).into(),
            Duration::from_secs(5),
        )
        .unwrap();
    let stream: TcpStream = socket.into();
    let (mut reader, _) = listener.accept().unwrap();
    reader
        .set_read_timeout(Some(Duration::from_secs(30)))
        .unwrap();
    let receiver = std::thread::spawn(move || {
        let mut buf = vec![0u8; 1 << 20];
        let mut left = bytes;
        let mut checksum = 0u64;
        while left > 0 {
            let read = reader.read(&mut buf).unwrap();
            assert!(read > 0, "connection closed early");
            if verify {
                checksum = buf[..read]
                    .iter()
                    .fold(checksum, |sum, &b| sum.wrapping_add(u64::from(b)));
            }
            left -= read.min(left);
        }
        checksum
    });
    let started = Instant::now();
    let chunk: Vec<u8> = (0..1usize << 20)
        .map(|i| u8::try_from(i % 251).unwrap())
        .collect();
    let mut sent = 0;
    let mut expected = 0u64;
    let mut writer = stream;
    while sent < bytes {
        let len = chunk.len().min(bytes - sent);
        writer.write_all(&chunk[..len]).unwrap();
        if verify {
            expected = chunk[..len]
                .iter()
                .fold(expected, |sum, &b| sum.wrapping_add(u64::from(b)));
        }
        sent += len;
    }
    let got = receiver.join().unwrap();
    let elapsed = started.elapsed();
    assert_eq!(got, expected, "bytes changed in transit");
    elapsed
}

/// `count` UDP round trips through the mirror (a client on `port + 500`,
/// an echo socket on `port`); returns the mean time of one. Every packet
/// finds the queue empty, so each one costs a wakeup of the mirror task.
fn udp_round_trip(port: u16, count: u32) -> Duration {
    let echo = UdpSocket::bind(SocketAddr::new(IpAddr::V4(LOCAL), port)).unwrap();
    echo.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let client = UdpSocket::bind(SocketAddr::new(IpAddr::V4(LOCAL), port + 500)).unwrap();
    client
        .set_read_timeout(Some(Duration::from_secs(5)))
        .unwrap();
    client
        .connect(SocketAddr::new(IpAddr::V4(REMOTE), port))
        .unwrap();
    let echoer = std::thread::spawn(move || {
        let mut buf = [0u8; 64];
        for _ in 0..count {
            let (len, from) = echo.recv_from(&mut buf).unwrap();
            echo.send_to(&buf[..len], from).unwrap();
        }
    });
    let mut buf = [0u8; 64];
    let started = Instant::now();
    for round in 0..count {
        client.send(&round.to_be_bytes()).unwrap();
        let len = client.recv(&mut buf).unwrap();
        assert_eq!(&buf[..len], &round.to_be_bytes());
    }
    let elapsed = started.elapsed();
    echoer.join().unwrap();
    elapsed / count
}

/// Median, minimum and maximum of `samples`.
fn spread(mut samples: Vec<f64>) -> (f64, f64, f64) {
    samples.sort_by(f64::total_cmp);
    (
        samples[samples.len() / 2],
        samples[0],
        samples[samples.len() - 1],
    )
}

fn gbps(bytes: usize, elapsed: Duration) -> f64 {
    #[expect(
        clippy::cast_precision_loss,
        reason = "a throughput figure, exact far beyond its precision"
    )]
    let bits = (bytes * 8) as f64;
    bits / elapsed.as_secs_f64() / 1e9
}

fn env_usize(name: &str, default: usize) -> usize {
    std::env::var(name)
        .ok()
        .and_then(|value| value.parse().ok())
        .unwrap_or(default)
}

#[test]
fn tokio_queue_carries_tcp() {
    if !in_netns("tokio_queue_carries_tcp", false) {
        return;
    }
    let _mirrored = Mirrored::start(Waiter::Tokio);
    tcp_bulk(43_000, 32 << 20, true);
    udp_round_trip(43_001, 100);
}

#[test]
fn tokio_queue_needs_a_runtime() {
    if !in_netns("tokio_queue_needs_a_runtime", false) {
        return;
    }
    let tun = Tun::create(&TunConfig::default().name("tokio%d")).unwrap();
    let (_, mut queues) = tun.into_parts();
    let queue = queues.pop().unwrap();
    // Nothing queued: the non-blocking calls report it instead of waiting.
    let (mut reader, writer) = queue.split();
    let mut frame = vec![0u8; FRAME];
    assert_eq!(reader.try_recv(&mut frame).unwrap(), None);
    // The link is down: the kernel refuses, it does not block.
    assert!(writer.try_send(&[0u8; 30]).is_err());
    drop((reader, writer));

    let tun = Tun::create(&TunConfig::default().name("tokio%d")).unwrap();
    let (_, mut queues) = tun.into_parts();
    let error = TokioTunQueue::new(queues.pop().unwrap()).unwrap_err();
    assert_eq!(error.kind(), std::io::ErrorKind::Other);
}

#[test]
#[ignore = "throughput comparison; run optimized with --ignored --nocapture"]
fn throughput_async_io_vs_tokio() {
    if !in_netns("throughput_async_io_vs_tokio", true) {
        return;
    }
    let bytes = env_usize("ISTMO_VPN_BENCH_BYTES", 8 << 30);
    let runs = env_usize("ISTMO_VPN_BENCH_RUNS", 10).max(1);
    for (base, waiter) in [(44_000, Waiter::AsyncIo), (45_000, Waiter::Tokio)] {
        let mirrored = Mirrored::start(waiter);
        // Warm-up: the first connection pays for neighbour and route setup.
        tcp_bulk(base, 16 << 20, true);
        let mut bulk = Vec::with_capacity(runs);
        let mut round_trip = Vec::with_capacity(runs);
        for run in 1..=runs {
            let port = base + 2 * u16::try_from(run).unwrap();
            bulk.push(gbps(bytes, tcp_bulk(port, bytes, false)));
            round_trip.push(udp_round_trip(port + 1, 20_000).as_secs_f64() * 1e6);
        }
        drop(mirrored);
        let (median, min, max) = spread(bulk);
        eprintln!(
            "{waiter:?}: TCP bulk median {median:.2} Gb/s over {runs} runs of {} MiB \
             (min {min:.2}, max {max:.2})",
            bytes >> 20,
        );
        let (median, min, max) = spread(round_trip);
        eprintln!(
            "{waiter:?}: UDP round trip median {median:.1} µs over {runs} runs of 20 000 \
             (min {min:.1}, max {max:.1})",
        );
    }
}
