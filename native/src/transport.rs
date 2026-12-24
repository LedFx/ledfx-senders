//! Protocol-independent, deadline-bounded UDP transport.
use pyo3::{PyErr, exceptions::PyOSError};
use std::cell::Cell;
use std::io;
use std::net::{Ipv4Addr, SocketAddrV4, UdpSocket};
use std::time::{Duration, Instant};

/// How long the datagrams of one frame may take to go out.
const FRAME_TIMEOUT: Duration = Duration::from_millis(200);

pub struct Datagram<'a> {
    pub bytes: &'a [u8],
    pub destination: SocketAddrV4,
}
pub trait DatagramTransport: Send {
    /// Errors accept zero; a failure after progress returns the accepted prefix,
    /// except an unreachable receiver, which this batch or the next reports.
    fn send_batch(&mut self, packets: &[Datagram<'_>], deadline: Instant) -> io::Result<usize>;
    /// Hand every datagram the receiver has sent to `each`, without waiting.
    /// An error is the OS's report that the receiver is gone.
    fn receive(&mut self, _each: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        Ok(())
    }
    /// Send every packet of one frame to the receiver, or fail.
    fn send_frame(&mut self, packets: &[Vec<u8>], destination: SocketAddrV4) -> io::Result<()> {
        let datagrams: Vec<Datagram<'_>> = packets
            .iter()
            .map(|bytes| Datagram { bytes, destination })
            .collect();
        let accepted = self.send_batch(&datagrams, Instant::now() + FRAME_TIMEOUT)?;
        if accepted < datagrams.len() {
            return Err(io::Error::new(
                io::ErrorKind::TimedOut,
                "frame not completely accepted",
            ));
        }
        Ok(())
    }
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
    /// Whether the sender reads what the receiver answers (`receive`).
    #[cfg(windows)]
    answers_read: Cell<bool>,
    /// A report that arrived part way through a batch, for the next one to raise.
    #[cfg(target_os = "linux")]
    reported: Cell<Option<io::Error>>,
    /// Sends in a row that failed with nothing queued to say why.
    #[cfg(target_os = "linux")]
    unexplained: Cell<u8>,
}
impl ReceiverSocket {
    fn open(address: SocketAddrV4) -> io::Result<Self> {
        let socket = open_socket()?;
        #[cfg(target_os = "linux")]
        linux_errors::enable(&socket)?;
        Ok(Self {
            socket,
            address,
            connected: Cell::new(false),
            #[cfg(windows)]
            answers_read: Cell::new(false),
            #[cfg(target_os = "linux")]
            reported: Cell::new(None),
            #[cfg(target_os = "linux")]
            unexplained: Cell::new(0),
        })
    }

    fn connected(&self) -> io::Result<&UdpSocket> {
        if !self.connected.get() {
            self.socket.connect(self.address)?;
            self.connected.set(true);
        }
        Ok(&self.socket)
    }

    /// Take every datagram and every report that is waiting. All reports are
    /// taken, so none is left for after the receiver is back.
    fn receive(&self, each: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        #[cfg(windows)]
        self.answers_read.set(true);
        #[cfg(target_os = "linux")]
        self.take_reported_error()?;
        self.read_waiting(each)
    }

    fn read_waiting(&self, each: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        if !self.connected.get() {
            return Ok(());
        }
        let mut gone = None;
        let mut datagram = [0u8; 2048];
        for _ in 0..64 {
            match self.socket.recv(&mut datagram) {
                Ok(size) => each(&datagram[..size]),
                Err(error) if error.kind() == io::ErrorKind::WouldBlock => break,
                Err(error) => {
                    if let Some(error) = self.receiver_gone(error) {
                        gone.get_or_insert(error);
                    }
                }
            }
        }
        gone.map_or(Ok(()), Err)
    }

    /// What a failed read says about the receiver, if it says it is gone. Linux
    /// fails a read for any ICMP error, and only its queue tells them apart.
    #[cfg(target_os = "linux")]
    fn receiver_gone(&self, _: io::Error) -> Option<io::Error> {
        match linux_errors::read(&self.socket) {
            linux_errors::Reports::ReceiverGone(error) => Some(error),
            _ => None,
        }
    }
    #[cfg(windows)]
    fn receiver_gone(&self, error: io::Error) -> Option<io::Error> {
        // A datagram larger than the buffer says nothing about the receiver.
        const WSAEMSGSIZE: i32 = 10040;
        (error.raw_os_error() != Some(WSAEMSGSIZE)).then(|| refused_not_reset(error))
    }
    #[cfg(not(any(target_os = "linux", windows)))]
    fn receiver_gone(&self, error: io::Error) -> Option<io::Error> {
        unreachable(&error).then_some(error)
    }

    /// Raise the report the last batch kept. Whatever was queued since tells of
    /// the same datagrams, so it is taken too: none is left for after the
    /// receiver is back.
    #[cfg(target_os = "linux")]
    fn take_reported_error(&self) -> io::Result<()> {
        match self.reported.take() {
            Some(error) => {
                linux_errors::read(&self.socket);
                Err(error)
            }
            None => Ok(()),
        }
    }

    /// What one submission of `submitted` datagrams came to. An ICMP error fails
    /// the next send before its datagram goes out, so that datagram is always
    /// still to send. A report that the receiver is gone fails a batch before
    /// its first datagram; later on, the batch finishes and the next one raises
    /// it, so no frame is cut short or sent twice. An error about one datagram
    /// only, such as time exceeded, fails nothing.
    #[cfg(target_os = "linux")]
    fn settle(
        &self,
        result: io::Result<usize>,
        submitted: usize,
        batch_started: bool,
    ) -> io::Result<usize> {
        use linux_errors::Reports;
        const UNEXPLAINED_RETRIES: u8 = 3;
        let unexplained = self.unexplained.take();
        let submit_again = || Err(io::ErrorKind::Interrupted.into());
        let report = |error| {
            if batch_started {
                self.reported.set(Some(error));
                submit_again()
            } else {
                Err(error)
            }
        };
        match result {
            Ok(sent) => {
                // sendmmsg stops at an error but does not say which.
                if sent < submitted
                    && let Reports::ReceiverGone(error) = linux_errors::read(&self.socket)
                {
                    self.reported.set(Some(error));
                }
                Ok(sent)
            }
            Err(error)
                if matches!(
                    error.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::Interrupted
                ) =>
            {
                Err(error)
            }
            // A full device queue dropped the datagram. Without IP_RECVERR Linux
            // calls that sent, and a late frame is worth no more than a lost one.
            Err(error) if error.raw_os_error() == Some(libc::ENOBUFS) => Ok(1),
            Err(error) => match linux_errors::read(&self.socket) {
                Reports::ReceiverGone(error) => report(error),
                Reports::OtherOnly => submit_again(),
                // Datagrams from the receiver, which nothing reads, share the
                // queue's space: they may have kept the reason out of it.
                Reports::None if self.drop_received() => report(error),
                // Linux queues an error, then fails the next send: a read in
                // between leaves a failure whose reason is already dealt with.
                // One that stays, such as no route, is the send's own.
                Reports::None if unexplained < UNEXPLAINED_RETRIES => {
                    self.unexplained.set(unexplained + 1);
                    submit_again()
                }
                Reports::None => Err(error),
            },
        }
    }

    /// Drops the receiver's own datagrams, and says whether there were any.
    #[cfg(target_os = "linux")]
    fn drop_received(&self) -> bool {
        let mut dropped = false;
        while self.socket.recv(&mut [0u8; 1]).is_ok() {
            dropped = true;
        }
        dropped
    }

    /// Windows reports a receiver's ICMP port-unreachable on the socket's next
    /// receive, as WSAECONNRESET, where Linux and macOS report it on the next
    /// send. Receive what is waiting before sending, so the send reports it.
    /// Unless the sender reads the receiver's own datagrams, they are dropped.
    #[cfg(windows)]
    fn take_reported_error(&self) -> io::Result<()> {
        if self.answers_read.get() {
            return Ok(());
        }
        self.read_waiting(&mut |_| {})
    }
}

/// Linux's extended socket errors. A connected UDP socket is told of a closed
/// port, but of a host that does not answer (ICMP host unreachable, also what
/// the kernel sends itself when ARP fails) only with IP_RECVERR. That option
/// also queues each ICMP error on the socket. The queue is what tells a missing
/// host from an expired TTL, since both fail a send with EHOSTUNREACH.
#[cfg(target_os = "linux")]
mod linux_errors {
    use std::io;
    use std::net::UdpSocket;
    use std::os::fd::AsRawFd;

    const ICMP_DEST_UNREACH: u8 = 3;
    const ICMP_FRAG_NEEDED: u8 = 4;

    pub enum Reports {
        None,
        /// ICMP errors, but none that says the receiver is gone.
        OtherOnly,
        ReceiverGone(io::Error),
    }

    pub fn enable(socket: &UdpSocket) -> io::Result<()> {
        let on: libc::c_int = 1;
        // SAFETY: the option value is one live c_int, and its size is given.
        let result = unsafe {
            libc::setsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_RECVERR,
                (&raw const on).cast(),
                std::mem::size_of_val(&on) as _,
            )
        };
        if result < 0 {
            return Err(io::Error::last_os_error());
        }
        Ok(())
    }

    /// Empties the error queue, which also clears the error the next send would
    /// fail with. The socket's receive buffer bounds the queue: past that Linux
    /// drops entries but still fails the next send, which empties it here.
    pub fn read(socket: &UdpSocket) -> Reports {
        let mut reports = Reports::None;
        while let Some(error) = next(socket) {
            if error.ee_origin != libc::SO_EE_ORIGIN_ICMP {
                continue;
            }
            let gone = error.ee_type == ICMP_DEST_UNREACH && error.ee_code != ICMP_FRAG_NEEDED;
            if gone {
                reports =
                    Reports::ReceiverGone(io::Error::from_raw_os_error(error.ee_errno as i32));
            } else if matches!(reports, Reports::None) {
                reports = Reports::OtherOnly;
            }
        }
        reports
    }

    fn next(socket: &UdpSocket) -> Option<libc::sock_extended_err> {
        // Room for the error and the offender's address; u64 aligns the headers.
        let mut control = [0u64; 16];
        // Linux needs no room for the datagram that failed. QEMU does, when it runs
        // the program for another CPU: without any it returns 0 and never asks Linux.
        let mut payload = [0u8; 1];
        let mut iovec = libc::iovec {
            iov_base: payload.as_mut_ptr().cast(),
            iov_len: payload.len(),
        };
        // SAFETY: an all-zero msghdr is valid: null pointers and zero lengths.
        let mut message: libc::msghdr = unsafe { std::mem::zeroed() };
        message.msg_iov = &raw mut iovec;
        message.msg_iovlen = 1;
        loop {
            message.msg_control = control.as_mut_ptr().cast();
            message.msg_controllen = std::mem::size_of_val(&control) as _;
            // SAFETY: message points at the live control buffer and at one live
            // iovec with its byte, so the kernel writes only to the three of them.
            let result = unsafe {
                libc::recvmsg(
                    socket.as_raw_fd(),
                    &mut message,
                    libc::MSG_ERRQUEUE | libc::MSG_DONTWAIT,
                )
            };
            if result >= 0 {
                break;
            }
            if io::Error::last_os_error().kind() != io::ErrorKind::Interrupted {
                return None;
            }
        }
        // SAFETY: the kernel filled control with msg_controllen bytes of whole
        // headers, which the CMSG macros walk. An IP_RECVERR header's data
        // starts with a sock_extended_err, read unaligned.
        unsafe {
            let mut header = libc::CMSG_FIRSTHDR(&message);
            while !header.is_null() {
                if (*header).cmsg_level == libc::IPPROTO_IP
                    && (*header).cmsg_type == libc::IP_RECVERR
                {
                    return Some(std::ptr::read_unaligned(libc::CMSG_DATA(header).cast()));
                }
                header = libc::CMSG_NXTHDR(&message, header);
            }
        }
        None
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
        let (receiver, groups) = match destinations {
            Destinations::Groups => (None, Some(open_socket()?)),
            Destinations::Receiver(address) => (Some(ReceiverSocket::open(address)?), None),
            Destinations::ReceiverAndGroups(address) => {
                (Some(ReceiverSocket::open(address)?), Some(open_socket()?))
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
        #[cfg(any(target_os = "linux", windows))]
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
                let send_one = || {
                    let p = &packets[offset];
                    let written = match route {
                        Route::Receiver(socket) => socket.send(p.bytes),
                        Route::Groups(socket) => socket.send_to(p.bytes, p.destination),
                    }
                    .map_err(refused_not_reset)?;
                    complete_datagram(written, p.bytes.len())
                };
                #[cfg(target_os = "linux")]
                {
                    let (result, submitted) = if self.batched {
                        let run = &packets[offset..offset + run];
                        (self.linux_batch(route, run), run.len())
                    } else {
                        (send_one(), 1)
                    };
                    match (route, &self.receiver) {
                        (Route::Receiver(_), Some(receiver)) => {
                            receiver.settle(result, submitted, offset > 0)
                        }
                        _ => result,
                    }
                }
                #[cfg(not(target_os = "linux"))]
                {
                    let _ = run;
                    send_one()
                }
            },
            |deadline| match last_socket.get() {
                Some(socket) => self.wait(socket, deadline),
                None => Err(io::Error::new(io::ErrorKind::NotConnected, "closed socket")),
            },
        )
    }

    fn receive(&mut self, each: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        match &self.receiver {
            Some(receiver) => receiver.receive(each),
            None => Ok(()),
        }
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
