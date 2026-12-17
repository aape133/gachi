//! One UDP socket for IPv4 and IPv6 (dual-stack), so peers with IPv6 can often connect
//! directly with no NAT in the way.
//!
//! On a dual-stack socket the OS shows IPv4 peers as IPv4-mapped IPv6 addresses
//! (`::ffff:1.2.3.4`). Everything outside this module sees plain addresses: we map on the
//! way out and unmap on the way in, so comparing routes just works.

use arc_swap::ArcSwap;
use socket2::{Domain, Protocol, Socket, Type};
use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, SocketAddrV4, SocketAddrV6, UdpSocket};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;

pub struct Sock {
    inner: UdpSocket,
    v6: bool,
    /// the addresses sent to from an address of ours other than the system's pick
    from: Arc<Sources>,
}

/// An address of ours to send from, and the network adapter it is on.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Source {
    pub ip: IpAddr,
    /// the adapter's number in the system (0: whichever has the address)
    pub index: u32,
}

/// The addresses a socket does not leave to the system how it reaches: each with the
/// address of ours, and the adapter, to send from. The system sends through the adapter
/// its routes put first. With that one unticked in the settings and another one that
/// leads there as well, nothing was sent at all (see `adapters::Paths`, which keeps this
/// list). Read at every send, the audio callback's among them: no lock, and with nothing
/// listed, as nearly always, one flag and no more.
#[derive(Default)]
pub struct Sources {
    any: AtomicBool,
    list: ArcSwap<Vec<(IpAddr, Source)>>,
}

impl Sources {
    pub(crate) fn set(&self, list: Vec<(IpAddr, Source)>) {
        let any = !list.is_empty();
        self.list.store(Arc::new(list));
        self.any.store(any, Ordering::Release);
    }

    /// The address of ours to send from toward `to`, where that is not the system's pick.
    pub fn toward(&self, to: IpAddr) -> Option<Source> {
        if !self.any.load(Ordering::Acquire) {
            return None;
        }
        (self.list.load().iter().find(|(at, _)| *at == to)).map(|(_, from)| *from)
    }
}

/// In this crate's own tests sockets are opened on this PC's loopback address only: Windows
/// asks "allow this app on the network?" for every new program that opens one on all
/// addresses, and a test program is a new one each time the code changes. (IPv4 only then:
/// one socket cannot be on both loopback addresses. `GACHI_TEST_ALL_ADDRESSES=1` runs the
/// tests on the sockets the app really opens, the dual-stack ones included.)
pub(crate) fn this_pc_only() -> bool {
    cfg!(test) && std::env::var_os("GACHI_TEST_ALL_ADDRESSES").is_none()
}

/// The IPv4 address to open a socket on: every one of this PC's (see [`this_pc_only`]).
pub(crate) fn any_v4() -> Ipv4Addr {
    if this_pc_only() {
        Ipv4Addr::LOCALHOST
    } else {
        Ipv4Addr::UNSPECIFIED
    }
}

/// As [`any_v4`], for IPv6.
pub(crate) fn any_v6() -> Ipv6Addr {
    if this_pc_only() {
        Ipv6Addr::LOCALHOST
    } else {
        Ipv6Addr::UNSPECIFIED
    }
}

impl Sock {
    /// Dual-stack `[::]:0`, or IPv4-only `0.0.0.0:0` where IPv6 is unavailable.
    pub fn bind() -> io::Result<Self> {
        Self::bind_on(0)
    }

    /// As [`bind`](Self::bind), on `port` (0: any the system gives). Fails when the port is
    /// taken (another program, another gachi): the caller decides what then.
    pub fn bind_on(port: u16) -> io::Result<Self> {
        let dual = if this_pc_only() {
            Err(io::Error::new(io::ErrorKind::Unsupported, "tests: IPv4"))
        } else {
            Self::bind_dual(port)
        };
        match dual {
            Ok(s) => Ok(s),
            Err(e) if e.kind() == io::ErrorKind::AddrInUse => Err(e),
            Err(e) => {
                tracing::info!("no IPv6 socket ({e}), using IPv4 only");
                let inner = UdpSocket::bind(SocketAddr::from((any_v4(), port)))?;
                let s = Socket::from(inner);
                tune(&s, false);
                Ok(Self {
                    inner: s.into(),
                    v6: false,
                    from: Arc::default(),
                })
            }
        }
    }

    fn bind_dual(port: u16) -> io::Result<Self> {
        let s = Socket::new(Domain::IPV6, Type::DGRAM, Some(Protocol::UDP))?;
        s.set_only_v6(false)?;
        s.bind(&SocketAddr::from((Ipv6Addr::UNSPECIFIED, port)).into())?;
        tune(&s, true);
        Ok(Self {
            inner: s.into(),
            v6: true,
            from: Arc::default(),
        })
    }

    pub fn is_dual_stack(&self) -> bool {
        self.v6
    }

    pub fn port(&self) -> u16 {
        self.inner.local_addr().map(|a| a.port()).unwrap_or(0)
    }

    /// The addresses this socket sends to from an address of ours it is told (see
    /// [`Sources`]): the list to fill.
    pub fn sources(&self) -> Arc<Sources> {
        self.from.clone()
    }

    pub fn send_to(&self, buf: &[u8], addr: SocketAddr) -> io::Result<usize> {
        let to = match (self.v6, addr) {
            (true, SocketAddr::V4(a)) => {
                SocketAddr::V6(SocketAddrV6::new(a.ip().to_ipv6_mapped(), a.port(), 0, 0))
            }
            (false, SocketAddr::V6(_)) => {
                return Err(io::Error::new(
                    io::ErrorKind::Unsupported,
                    "IPv6 address on an IPv4 socket",
                ));
            }
            (_, a) => a,
        };
        match self.from.toward(addr.ip()) {
            Some(from) if from.ip.is_ipv4() == addr.is_ipv4() => self.send_from(buf, to, from),
            _ => self.inner.send_to(buf, to),
        }
    }

    /// As [`send_to`](Self::send_to), from the address `from` of ours and through its
    /// adapter: the datagram carries both to the system (`IP_PKTINFO`, `IPV6_PKTINFO`),
    /// which picks them by its routes else. On the socket for both IPv4 and IPv6, an
    /// IPv4 address goes with the IPv4 one, as on a socket for IPv4 alone. Checked on
    /// Windows 11, on a PC with a cable and Wi-Fi to one router (the test by hand in
    /// `adapters`, which reads how many datagrams each adapter sent): of 200 told Wi-Fi,
    /// 200 left through it, to the router's network and toward the internet alike; left
    /// to the system, all left through the cable and none through Wi-Fi. IPv6 not
    /// checked.
    #[cfg(windows)]
    fn send_from(&self, buf: &[u8], to: SocketAddr, from: Source) -> io::Result<usize> {
        let (control, len) = pktinfo(from);
        let to = socket2::SockAddr::from(to);
        let bufs = [io::IoSlice::new(buf)];
        let msg = socket2::MsgHdr::new()
            .with_addr(&to)
            .with_buffers(&bufs)
            .with_control(&control.0[..len]);
        socket2::SockRef::from(&self.inner).sendmsg(&msg, 0)
    }

    /// (Elsewhere the system's routes are left as they are.)
    #[cfg(not(windows))]
    fn send_from(&self, buf: &[u8], to: SocketAddr, _from: Source) -> io::Result<usize> {
        self.inner.send_to(buf, to)
    }

    pub fn recv_from(&self, buf: &mut [u8]) -> io::Result<(usize, SocketAddr)> {
        let (n, from) = self.inner.recv_from(buf)?;
        Ok((n, canonical(from)))
    }

    pub fn set_read_timeout(&self, t: Option<Duration>) -> io::Result<()> {
        self.inner.set_read_timeout(t)
    }

    /// From now on no call on this socket waits: a send the system has no room for fails
    /// with `WouldBlock` (the packet is dropped) instead of holding up the caller. Audio is
    /// sent from the audio callback: a send that waited for the kernel's send buffer (full
    /// when the link stalls with many peers) stopped our own sound with it. Reading waits in
    /// [`Sock::wait_readable`] instead. (Windows; elsewhere sockets stay as they are.)
    pub fn set_nonblocking(&self) -> io::Result<()> {
        if cfg!(windows) {
            self.inner.set_nonblocking(true)
        } else {
            Ok(())
        }
    }

    /// Waits up to `timeout` for a datagram to read; true when one (or an error to read)
    /// is there. Wakes as soon as one arrives.
    #[cfg(windows)]
    pub fn wait_readable(&self, timeout: Duration) -> bool {
        use std::os::windows::io::AsRawSocket;
        use windows_sys::Win32::Networking::WinSock::{WSAPoll, POLLRDNORM, WSAPOLLFD};
        let mut fd = WSAPOLLFD {
            fd: self.inner.as_raw_socket() as _,
            events: POLLRDNORM,
            revents: 0,
        };
        let ms = timeout.as_millis().min(i32::MAX as u128) as i32;
        // SAFETY: one descriptor of our open socket, valid for the call
        let ready = unsafe { WSAPoll(&mut fd, 1, ms) };
        if ready < 0 {
            // (an error that stays must not make the receive loop spin: wait as asked)
            std::thread::sleep(timeout);
        }
        ready > 0
    }

    /// (Elsewhere the socket blocks, with a read timeout: reading itself waits.)
    #[cfg(not(windows))]
    pub fn wait_readable(&self, _timeout: Duration) -> bool {
        true
    }
}

/// Bigger kernel buffers (a burst from 7 peers must not overflow the default 64 KB and
/// turn into loss) and DSCP "Expedited Forwarding", which routers and Wi-Fi (WMM voice
/// queue) that honor it send first. Both are best effort. Checked on the wire on Windows 11
/// (`examples/dscp_probe.rs` + pktmon): IPv4 from this dual-stack socket and IPv6 both
/// leave marked 46.
fn tune(s: &Socket, v6: bool) {
    const BUF: usize = 1 << 20;
    const DSCP_EF: u32 = 46 << 2;
    let _ = s.set_recv_buffer_size(BUF);
    let _ = s.set_send_buffer_size(BUF);
    let _ = s.set_tos_v4(DSCP_EF); // IPv4 (and IPv4-mapped traffic on most systems)
    if v6 {
        #[cfg(not(windows))]
        let _ = s.set_tclass_v6(DSCP_EF);
        // socket2 has no IPV6_TCLASS on Windows, but Windows takes it
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawSocket;
            use windows_sys::Win32::Networking::WinSock::{setsockopt, IPPROTO_IPV6, IPV6_TCLASS};
            let v = DSCP_EF as i32;
            // SAFETY: our open socket; a 4-byte int option value that outlives the call
            unsafe {
                setsockopt(
                    s.as_raw_socket() as _,
                    IPPROTO_IPV6,
                    IPV6_TCLASS,
                    &v as *const i32 as *const u8,
                    4,
                )
            };
        }
    }
}

/// Room for one control message that names an address and an adapter (see [`pktinfo`]).
#[cfg(windows)]
#[repr(C, align(8))]
struct Control([u8; 40]);

/// The control message that has a datagram sent from `from`, as the system reads it: a
/// header (the length of header and data, the level, the type: `WSACMSGHDR`), then, at
/// the next multiple of a pointer's size, the address as it goes on the wire and the
/// adapter's number (`in_pktinfo`, `in6_pktinfo`). With it, how much of the room is used.
#[cfg(windows)]
fn pktinfo(from: Source) -> (Control, usize) {
    use windows_sys::Win32::Networking::WinSock::{
        IPPROTO_IP, IPPROTO_IPV6, IPV6_PKTINFO, IP_PKTINFO,
    };
    const WORD: usize = std::mem::size_of::<usize>();
    const HEAD: usize = (WORD + 8).div_ceil(WORD) * WORD;
    let mut room = Control([0; 40]);
    let mut put = |at: usize, bytes: &[u8]| room.0[at..at + bytes.len()].copy_from_slice(bytes);
    let (level, kind, address) = match from.ip {
        IpAddr::V4(ip) => {
            put(HEAD, &ip.octets());
            (IPPROTO_IP, IP_PKTINFO, 4)
        }
        IpAddr::V6(ip) => {
            put(HEAD, &ip.octets());
            (IPPROTO_IPV6, IPV6_PKTINFO, 16)
        }
    };
    put(HEAD + address, &from.index.to_ne_bytes());
    let data = address + 4;
    put(0, &(HEAD + data).to_ne_bytes());
    put(WORD, &level.to_ne_bytes());
    put(WORD + 4, &kind.to_ne_bytes());
    (room, HEAD + data.div_ceil(WORD) * WORD)
}

/// `::ffff:1.2.3.4` → `1.2.3.4`.
pub fn canonical(a: SocketAddr) -> SocketAddr {
    match a {
        SocketAddr::V6(v6) => match v6.ip().to_ipv4_mapped() {
            Some(v4) => SocketAddr::V4(SocketAddrV4::new(v4, v6.port())),
            None => a,
        },
        a => a,
    }
}

/// Our global IPv6 address, if this machine has IPv6 internet. (UDP `connect` sends nothing;
/// it only asks the OS which source address it would use.)
pub fn global_ipv6() -> Option<Ipv6Addr> {
    let probe = UdpSocket::bind(SocketAddr::from((any_v6(), 0))).ok()?;
    probe.connect("[2001:4860:4860::8888]:53").ok()?;
    let SocketAddr::V6(local) = probe.local_addr().ok()? else {
        return None;
    };
    let ip = *local.ip();
    is_global_v6(ip).then_some(ip)
}

/// An IPv6 address on the internet: global unicast is 2000::/3 (not link-local fe80::/10,
/// ULA fc00::/7, loopback).
pub(crate) fn is_global_v6(ip: Ipv6Addr) -> bool {
    (ip.segments()[0] & 0xe000) == 0x2000
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::IpAddr;

    #[test]
    fn dual_stack_talks_to_ipv4_with_plain_addresses() {
        let a = Sock::bind().unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        b.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let a_port = a.port();
        a.send_to(b"hi", b.local_addr().unwrap()).unwrap();
        let mut buf = [0u8; 8];
        let (n, from) = b.recv_from(&mut buf).unwrap();
        assert_eq!(&buf[..n], b"hi");
        assert_eq!(from.port(), a_port);
        b.send_to(b"yo", from).unwrap();
        a.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let (_, back) = a.recv_from(&mut buf).unwrap();
        assert_eq!(
            back,
            b.local_addr().unwrap(),
            "seen as plain IPv4, not ::ffff:…"
        );
    }

    /// A datagram to an address the socket is told a source for is sent with that source
    /// handed to the system, and arrives; one to another address, or with nothing told,
    /// goes as before. (On this PC's own address the system has nothing to choose: that
    /// it goes out through the adapter told is looked at by hand, on a socket as the app
    /// opens it. See `adapters::tests::goes_out_through_the_adapter_it_is_told`.)
    #[test]
    fn sends_from_the_address_it_is_told() {
        let a = Sock::bind().unwrap();
        let b = UdpSocket::bind("127.0.0.1:0").unwrap();
        b.set_read_timeout(Some(Duration::from_secs(1))).unwrap();
        let to = b.local_addr().unwrap();
        let from = |ip: &str, index| Source {
            ip: ip.parse().unwrap(),
            index,
        };
        let heard = |what: &[u8]| {
            let mut buf = [0u8; 8];
            let (n, from) = b.recv_from(&mut buf).unwrap();
            assert_eq!((&buf[..n], from.port()), (what, a.port()));
        };
        a.sources().set(vec![(to.ip(), from("127.0.0.1", 0))]);
        assert_eq!(a.sources().toward(to.ip()), Some(from("127.0.0.1", 0)));
        a.send_to(b"hi", to).unwrap();
        heard(b"hi");
        // (another address than the one listed: as the system has it)
        let other = "192.0.2.9".parse().unwrap();
        a.sources().set(vec![(other, from("192.0.2.1", 0))]);
        assert_eq!(a.sources().toward(to.ip()), None);
        a.send_to(b"yo", to).unwrap();
        heard(b"yo");
        // (an IPv6 address to send from does not go with an IPv4 one to send to)
        a.sources().set(vec![(to.ip(), from("2001:db8::7", 0))]);
        a.send_to(b"v4", to).unwrap();
        heard(b"v4");
        a.sources().set(Vec::new());
        a.send_to(b"ok", to).unwrap();
        heard(b"ok");
    }

    /// The control message is laid out as the system reads it.
    #[cfg(all(windows, target_pointer_width = "64"))]
    #[test]
    fn the_source_goes_with_the_datagram_as_the_system_reads_it() {
        let (room, len) = pktinfo(Source {
            ip: "192.168.0.7".parse().unwrap(),
            index: 12,
        });
        let mut want = vec![24, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 19, 0, 0, 0];
        want.extend([192, 168, 0, 7, 12, 0, 0, 0]);
        assert_eq!(&room.0[..len], &want[..]);
        let (room, len) = pktinfo(Source {
            ip: "2001:db8::7".parse().unwrap(),
            index: 5,
        });
        let mut want = vec![36, 0, 0, 0, 0, 0, 0, 0, 41, 0, 0, 0, 19, 0, 0, 0];
        want.extend([0x20, 1, 0x0d, 0xb8, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 7]);
        // (the adapter, and the message filled up to a multiple of eight)
        want.extend([5, 0, 0, 0, 0, 0, 0, 0]);
        assert_eq!(&room.0[..len], &want[..]);
    }

    #[test]
    fn canonical_unmaps() {
        let mapped: SocketAddr = "[::ffff:10.0.0.1]:5000".parse().unwrap();
        assert_eq!(
            canonical(mapped),
            "10.0.0.1:5000".parse::<SocketAddr>().unwrap()
        );
        let v6: SocketAddr = "[2001:db8::1]:5000".parse().unwrap();
        assert_eq!(canonical(v6), v6);
    }

    /// A chosen port is used; a taken one is refused (not quietly swapped for another).
    #[test]
    fn a_chosen_port_is_bound_or_refused() {
        let free = Sock::bind().unwrap().port(); // (free a moment ago)
        let a = Sock::bind_on(free).expect("the port just freed");
        assert_eq!(a.port(), free);
        let again = Sock::bind_on(free);
        // (the kind the app tells "another program has it" by: one the system keeps for
        // something else is refused another way)
        assert_eq!(
            again.err().map(|e| e.kind()),
            Some(io::ErrorKind::AddrInUse),
            "a second socket on the same port"
        );
    }

    /// A non-blocking socket waits for a datagram in `wait_readable`: no longer than asked
    /// when none comes, and wakes at once when one does. Reading returns at once.
    #[cfg(windows)]
    #[test]
    fn waiting_for_a_datagram_ends_when_it_comes() {
        use std::time::Instant;
        let a = Sock::bind().unwrap();
        let b = Sock::bind().unwrap();
        a.set_nonblocking().unwrap();
        let to_a = SocketAddr::new(IpAddr::V4(Ipv4Addr::LOCALHOST), a.port());
        let mut buf = [0u8; 64];
        let t = Instant::now();
        assert_eq!(
            a.recv_from(&mut buf).unwrap_err().kind(),
            io::ErrorKind::WouldBlock
        );
        // (far below the 100 ms wait below; 5 ms failed now and then on a busy PC)
        assert!(
            t.elapsed() < Duration::from_millis(50),
            "reading waited {:?}",
            t.elapsed()
        );
        let t = Instant::now();
        assert!(!a.wait_readable(Duration::from_millis(100)));
        assert!(
            t.elapsed() >= Duration::from_millis(80),
            "woke after {:?} with nothing there",
            t.elapsed()
        );
        let sender = std::thread::spawn(move || {
            std::thread::sleep(Duration::from_millis(30));
            b.send_to(b"hi", to_a).unwrap();
        });
        let t = Instant::now();
        assert!(a.wait_readable(Duration::from_secs(2)));
        assert!(
            t.elapsed() < Duration::from_millis(500),
            "woke {:?} after the datagram",
            t.elapsed()
        );
        assert_eq!(a.recv_from(&mut buf).unwrap().0, 2);
        sender.join().unwrap();
    }
}
