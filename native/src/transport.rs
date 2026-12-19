//! Protocol-independent, deadline-bounded UDP transport.
use pyo3::{PyErr, exceptions::PyOSError};
use std::cell::Cell;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::Instant;

pub struct Datagram<'a> {
    pub bytes: &'a [u8],
    pub destination: SocketAddrV4,
}
pub trait DatagramTransport: Send {
    /// Errors accept zero; a failure after progress returns the accepted prefix,
    /// except an unreachable receiver, which is always reported.
    fn send_batch(&mut self, packets: &[Datagram<'_>], deadline: Instant) -> io::Result<usize>;
    fn close(&mut self);
}

/// Where a socket transport's datagrams go, which decides the sockets it opens.
pub enum Destinations {
    /// Multicast groups or a broadcast: one unconnected socket. No one receiver
    /// answers, so there is nothing to report.
    Groups,
    /// One unicast receiver: a socket connected to it, so the OS reports a
    /// receiver that is gone (ECONNREFUSED, EHOSTUNREACH) on a later send.
    Receiver(SocketAddrV4),
    /// One unicast receiver, and multicast groups besides: E1.31 unicast sends
    /// its universes and sync to the receiver, and only discovery to its group.
    ReceiverAndGroups(SocketAddrV4),
}

/// A socket for the one unicast receiver. It connects on its first send, and
/// again on the next send after a connect fails, so a receiver with no route
/// yet fails each send, as an unconnected socket did, not the constructor.
struct ReceiverSocket {
    socket: UdpSocket,
    address: SocketAddrV4,
    connected: Cell<bool>,
}
impl ReceiverSocket {
    fn connected(&self) -> io::Result<&UdpSocket> {
        if !self.connected.get() {
            self.socket.connect(self.address)?;
            self.connected.set(true);
        }
        Ok(&self.socket)
    }

    /// Windows reports a receiver's ICMP port-unreachable on the socket's next
    /// receive, as WSAECONNRESET, where Linux and macOS report it on the next
    /// send. Receive what is waiting before sending, so the send reports it.
    /// Every report waiting is taken, so none is left for after the receiver
    /// is back. Nothing reads the receiver's own datagrams: they are dropped.
    #[cfg(windows)]
    fn take_reported_error(&self) -> io::Result<()> {
        const WSAEMSGSIZE: i32 = 10040;
        if !self.connected.get() {
            return Ok(());
        }
        let mut reported = None;
        let mut datagram = [0u8; 2048];
        for _ in 0..64 {
            match self.socket.recv(&mut datagram) {
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                // A datagram larger than the buffer, dropped like the rest.
                Err(error) if error.raw_os_error() == Some(WSAEMSGSIZE) => {}
                Err(error) => {
                    reported.get_or_insert(error);
                }
                Ok(_) => {}
            }
        }
        match reported {
            Some(error) => Err(refused_not_reset(error)),
            None => Ok(()),
        }
    }
}

/// The socket a run of datagrams goes out on.
#[derive(Clone, Copy)]
enum Route<'a> {
    /// Connected to the receiver: send without an address.
    Receiver(&'a UdpSocket),
    /// Unconnected: send to each datagram's own address.
    Groups(&'a UdpSocket),
}
impl<'a> Route<'a> {
    fn socket(self) -> &'a UdpSocket {
        match self {
            Self::Receiver(socket) | Self::Groups(socket) => socket,
        }
    }
}

/// The OS's report that the receiver is gone. It must reach the caller even
/// after part of a batch went out: the OS reports it once, and an accepted
/// prefix would hide it.
fn unreachable(error: &io::Error) -> bool {
    matches!(
        error.kind(),
        io::ErrorKind::ConnectionRefused
            | io::ErrorKind::HostUnreachable
            | io::ErrorKind::NetworkUnreachable
    )
}

/// Windows reports a receiver's ICMP port-unreachable on a connected UDP socket
/// as WSAECONNRESET, where Linux and macOS report ECONNREFUSED. Report both as
/// refused: on UDP a reset can mean nothing else.
fn refused_not_reset(error: io::Error) -> io::Error {
    #[cfg(windows)]
    {
        const WSAECONNRESET: i32 = 10054;
        const WSAECONNREFUSED: i32 = 10061;
        if error.raw_os_error() == Some(WSAECONNRESET) {
            return io::Error::from_raw_os_error(WSAECONNREFUSED);
        }
    }
    error
}

/// A transport error as Python's `OSError`. An error from the OS keeps its
/// number, so Python raises the matching subclass (`ConnectionRefusedError`
/// for ECONNREFUSED) with `errno` set. An error of the transport's own, such
/// as a missed deadline, stays a plain `OSError` with its message.
pub fn os_error(error: io::Error) -> PyErr {
    match error.raw_os_error() {
        Some(code) => {
            // Python adds the number itself: "[Errno 111] Connection refused".
            let message = error.to_string();
            let description = message
                .strip_suffix(&format!(" (os error {code})"))
                .unwrap_or(&message)
                .to_owned();
            PyOSError::new_err((code, description))
        }
        None => PyOSError::new_err(error),
    }
}

fn open_socket() -> io::Result<UdpSocket> {
    let socket = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    socket.set_nonblocking(true)?;
    socket.set_multicast_ttl_v4(1)?;
    Ok(socket)
}

#[cfg(target_os = "linux")]
struct BatchStorage {
    addresses: Vec<libc::sockaddr_in>,
    iovecs: Vec<libc::iovec>,
    headers: Vec<libc::mmsghdr>,
}
// SAFETY: pointer fields are cleared after each synchronous syscall. Access is
// exclusive through RefCell under the engine mutex; nothing dereferences stored
// descriptors outside linux_batch, and no descriptor escapes this module.
#[cfg(target_os = "linux")]
unsafe impl Send for BatchStorage {}

pub struct SocketTransport {
    receiver: Option<ReceiverSocket>,
    groups: Option<UdpSocket>,
    pub batched: bool,
    pub batch_size: usize,
    pub syscalls: std::cell::Cell<u64>,
    pub readiness_waits: std::cell::Cell<u64>,
    #[cfg(target_os = "linux")]
    storage: std::cell::RefCell<BatchStorage>,
}
impl SocketTransport {
    /// Every socket the transport holds, or an error once it is closed.
    fn sockets(&self) -> io::Result<impl Iterator<Item = &UdpSocket>> {
        if self.closed() {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "socket closed"));
        }
        Ok(self
            .receiver
            .iter()
            .map(|receiver| &receiver.socket)
            .chain(self.groups.as_ref()))
    }

    pub fn set_broadcast(&self, enabled: bool) -> io::Result<()> {
        self.sockets()?
            .try_for_each(|socket| socket.set_broadcast(enabled))
    }
    pub fn broadcast(&self) -> io::Result<bool> {
        // set_broadcast sets every socket alike, so any one answers.
        match self.sockets()?.next() {
            Some(socket) => socket.broadcast(),
            None => Ok(false),
        }
    }

    /// Test seam: all multicast uses the loopback interface, never the LAN.
    pub fn loopback_multicast(&self) -> io::Result<()> {
        self.sockets()?.try_for_each(|socket| {
            socket2::SockRef::from(socket).set_multicast_if_v4(&Ipv4Addr::LOCALHOST)?;
            socket.set_multicast_loop_v4(true)
        })
    }

    pub fn new(destinations: Destinations, batched: bool, batch_size: usize) -> io::Result<Self> {
        if batch_size == 0 || batch_size > 1024 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid batch size",
            ));
        }
        let receiver = |address| -> io::Result<ReceiverSocket> {
            Ok(ReceiverSocket {
                socket: open_socket()?,
                address,
                connected: Cell::new(false),
            })
        };
        let (receiver, groups) = match destinations {
            Destinations::Groups => (None, Some(open_socket()?)),
            Destinations::Receiver(address) => (Some(receiver(address)?), None),
            Destinations::ReceiverAndGroups(address) => {
                (Some(receiver(address)?), Some(open_socket()?))
            }
        };
        Ok(Self {
            receiver,
            groups,
            batched,
            batch_size,
            syscalls: std::cell::Cell::new(0),
            readiness_waits: std::cell::Cell::new(0),
            #[cfg(target_os = "linux")]
            storage: std::cell::RefCell::new(BatchStorage {
                // SAFETY: all-zero sockaddr/iovec/msghdr have valid scalar and
                // null pointer representations. Fields are filled before use.
                addresses: (0..batch_size)
                    .map(|_| unsafe { std::mem::zeroed() })
                    .collect(),
                iovecs: (0..batch_size)
                    .map(|_| unsafe { std::mem::zeroed() })
                    .collect(),
                headers: (0..batch_size)
                    .map(|_| unsafe { std::mem::zeroed() })
                    .collect(),
            }),
        })
    }
    fn closed(&self) -> bool {
        self.receiver.is_none() && self.groups.is_none()
    }
    fn to_receiver(&self, destination: SocketAddrV4) -> bool {
        self.receiver
            .as_ref()
            .is_some_and(|receiver| receiver.address == destination)
    }
    fn route(&self, destination: SocketAddrV4) -> io::Result<Route<'_>> {
        match (&self.receiver, &self.groups) {
            (Some(receiver), _) if receiver.address == destination => {
                Ok(Route::Receiver(receiver.connected()?))
            }
            (_, Some(groups)) => Ok(Route::Groups(groups)),
            (None, None) => Err(io::Error::new(io::ErrorKind::NotConnected, "closed socket")),
            (Some(_), None) => Err(io::Error::new(
                io::ErrorKind::AddrNotAvailable,
                "no socket for this destination",
            )),
        }
    }
    fn wait(&self, socket: &UdpSocket, deadline: Instant) -> io::Result<()> {
        self.readiness_waits.set(self.readiness_waits.get() + 1);
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Err(io::Error::new(io::ErrorKind::TimedOut, "UDP deadline"));
        }
        #[cfg(unix)]
        {
            use std::os::fd::AsRawFd;
            let mut fd = libc::pollfd {
                fd: socket.as_raw_fd(),
                events: libc::POLLOUT,
                revents: 0,
            };
            let timeout = remaining.as_millis().max(1).min(i32::MAX as u128) as i32;
            // SAFETY: fd points to one initialized pollfd for the duration of poll.
            let result = unsafe { libc::poll(&mut fd, 1, timeout) };
            if result < 0 {
                return Err(io::Error::last_os_error());
            }
            if result == 0 {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "UDP deadline"));
            }
        }
        #[cfg(not(unix))]
        {
            let _ = socket;
            std::thread::sleep(remaining.min(std::time::Duration::from_millis(1)));
        }
        Ok(())
    }
    #[cfg(target_os = "linux")]
    fn linux_batch(&self, route: Route<'_>, packets: &[Datagram<'_>]) -> io::Result<usize> {
        use std::os::fd::AsRawFd;
        let mut storage = self.storage.borrow_mut();
        let BatchStorage {
            addresses,
            iovecs,
            headers,
        } = &mut *storage;
        for (i, p) in packets.iter().enumerate() {
            addresses[i] = libc::sockaddr_in {
                sin_family: libc::AF_INET as _,
                sin_port: p.destination.port().to_be(),
                sin_addr: libc::in_addr {
                    s_addr: u32::from_ne_bytes(p.destination.ip().octets()),
                },
                sin_zero: [0; 8],
            };
            iovecs[i] = libc::iovec {
                iov_base: p.bytes.as_ptr() as *mut _,
                iov_len: p.bytes.len(),
            };
            // SAFETY: null optional pointers and zero scalar fields are valid.
            headers[i] = unsafe { std::mem::zeroed() };
            // A connected socket sends to its peer: it takes no address.
            if let Route::Groups(_) = route {
                headers[i].msg_hdr.msg_name = &mut addresses[i] as *mut _ as *mut _;
                headers[i].msg_hdr.msg_namelen = std::mem::size_of::<libc::sockaddr_in>() as _;
            }
            headers[i].msg_hdr.msg_iov = &mut iovecs[i];
            headers[i].msg_hdr.msg_iovlen = 1;
        }
        // SAFETY: headers, addresses, iovecs and borrowed packet bytes are stable
        // through this synchronous call; kernel only reads borrowed payload bytes.
        let result = unsafe {
            libc::sendmmsg(
                route.socket().as_raw_fd(),
                headers.as_mut_ptr(),
                packets.len() as _,
                libc::MSG_DONTWAIT,
            )
        };
        let error = if result < 0 {
            Some(io::Error::last_os_error())
        } else {
            None
        };
        // Do not retain borrowed payload addresses or self-relative pointers.
        for i in 0..packets.len() {
            iovecs[i].iov_base = std::ptr::null_mut();
            headers[i].msg_hdr.msg_name = std::ptr::null_mut();
            headers[i].msg_hdr.msg_iov = std::ptr::null_mut();
        }
        if let Some(error) = error {
            return Err(error);
        }
        for (i, (h, p)) in headers
            .iter()
            .zip(packets)
            .take(result as usize)
            .enumerate()
        {
            if h.msg_len as usize != p.bytes.len() {
                return if i > 0 {
                    Ok(i)
                } else {
                    Err(io::Error::new(io::ErrorKind::WriteZero, "short UDP write"))
                };
            }
        }
        Ok(result as usize)
    }
}
impl DatagramTransport for SocketTransport {
    fn send_batch(&mut self, packets: &[Datagram<'_>], deadline: Instant) -> io::Result<usize> {
        if self.closed() {
            return Err(io::Error::new(io::ErrorKind::NotConnected, "closed socket"));
        }
        // Only a batch to the receiver takes its report: a batch to the groups
        // (E1.31 discovery) may have its errors dropped, and the report with them.
        #[cfg(windows)]
        if let Some(receiver) = &self.receiver
            && packets.iter().any(|p| p.destination == receiver.address)
        {
            receiver.take_reported_error()?;
        }
        // The socket the last submission used, for the readiness wait after it
        // would block.
        let last_socket = Cell::new(None::<&UdpSocket>);
        drive_batch(
            packets.len(),
            self.batch_size,
            deadline,
            Instant::now,
            |offset, end| {
                self.syscalls.set(self.syscalls.get() + 1);
                // One submission goes out one socket: stop the run where the
                // datagrams switch between the receiver and the groups.
                let first = packets[offset].destination;
                let route = self.route(first)?;
                last_socket.set(Some(route.socket()));
                let run = packets[offset..end]
                    .iter()
                    .take_while(|p| self.to_receiver(p.destination) == self.to_receiver(first))
                    .count();
                #[cfg(target_os = "linux")]
                if self.batched {
                    return self
                        .linux_batch(route, &packets[offset..offset + run])
                        .map_err(refused_not_reset);
                }
                #[cfg(not(target_os = "linux"))]
                let _ = run;
                let p = &packets[offset];
                let written = match route {
                    Route::Receiver(socket) => socket.send(p.bytes),
                    Route::Groups(socket) => socket.send_to(p.bytes, p.destination),
                }
                .map_err(refused_not_reset)?;
                complete_datagram(written, p.bytes.len())
            },
            |deadline| match last_socket.get() {
                Some(socket) => self.wait(socket, deadline),
                None => Err(io::Error::new(io::ErrorKind::NotConnected, "closed socket")),
            },
        )
    }

    fn close(&mut self) {
        self.receiver.take();
        self.groups.take();
    }
}

pub struct MemoryTransport {
    pub capture: bool,
    pub packets: Vec<(Vec<u8>, String)>,
}
impl DatagramTransport for MemoryTransport {
    fn send_batch(&mut self, packets: &[Datagram<'_>], _: Instant) -> io::Result<usize> {
        if self.capture {
            self.packets.extend(
                packets
                    .iter()
                    .map(|p| (p.bytes.to_vec(), p.destination.to_string())),
            );
        }
        Ok(packets.len())
    }
    fn close(&mut self) {}
}

fn complete_datagram(written: usize, expected: usize) -> io::Result<usize> {
    if written == expected {
        Ok(1)
    } else {
        Err(io::Error::new(io::ErrorKind::WriteZero, "short UDP write"))
    }
}
/// Shared retry policy, with injectable syscall/readiness/monotonic clock for tests.
fn drive_batch(
    count: usize,
    batch_size: usize,
    deadline: Instant,
    now: impl Fn() -> Instant,
    mut submit: impl FnMut(usize, usize) -> io::Result<usize>,
    mut wait: impl FnMut(Instant) -> io::Result<()>,
) -> io::Result<usize> {
    let mut accepted = 0;
    while accepted < count {
        if now() >= deadline {
            return if accepted > 0 {
                Ok(accepted)
            } else {
                Err(io::Error::new(io::ErrorKind::TimedOut, "UDP deadline"))
            };
        }
        let end = (accepted + batch_size).min(count);
        let result = match submit(accepted, end) {
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => match wait(deadline) {
                Ok(()) => continue,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => Err(e),
            },
            result => result,
        };
        match result {
            Ok(n) if n > 0 && n <= end - accepted => accepted += n,
            Ok(_) => {
                return if accepted > 0 {
                    Ok(accepted)
                } else {
                    Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "invalid UDP progress",
                    ))
                };
            }
            Err(e) => {
                return if accepted > 0 && !unreachable(&e) {
                    Ok(accepted)
                } else {
                    Err(e)
                };
            }
        }
    }
    Ok(accepted)
}
#[cfg(test)]
#[path = "../tests/transport.rs"]
mod tests;
