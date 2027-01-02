//! What the engines have in common: the lock, and the output to one receiver.
//!
//! A new sender of UDP datagrams to one light needs three things of its own: packets that
//! are written in place (`buffer::Banks`, or its own as in `twinkly.rs`), a `State` with
//! them and an `Output`, and a Python class around a `Mutex<State<Transport>>`:
//!
//! - its constructor takes `destination.receiver(None)?` and gives it to `Output::open`;
//! - its `send` takes the lock with `Input::lock` and copies the frame with the GIL (the
//!   `Input` outlives the lock, and the copy goes into `encoders::Channels` or `Banks`).
//!   Then, in `pace::work`, it converts it, fills the packets and calls
//!   `Output::send_frame`. `send_common` does that for `Input::common`;
//! - `connect`, `service(now)` and `close(blackout)` are what `Sender` in `_sender.py` calls.
//!   `ddp.rs` has them all. `lock`, `Output::check_open`, `Output::connected`, `Output::close`,
//!   `Transport::captures` and `TestLockGate::hold_lock` are all that the methods need.
//!
//! A sender that waits for answers, as `lifx.rs` does, reads them with
//! `output.transport.receive`. What only makes bytes, for a serial port or a session of the
//! caller, needs none of this: it is a function in `encoders.rs` around `encoders::encode`.
use crate::transport::{Datagram, DatagramTransport, Deadline, Destinations, Transport};
use pyo3::{
    exceptions::{PyOSError, PyRuntimeError},
    prelude::*,
    sync::MutexExt,
};
use std::{
    io,
    net::SocketAddrV4,
    sync::{Mutex, MutexGuard},
};

/// Evaluates a call with a constant: how many descriptors it puts on the stack for so many
/// packets. With more than 1024 packets it has to work in chunks. Writing 1024 descriptors
/// takes a microsecond, which a small frame needn't wait for.
macro_rules! with_descriptors {
    ($packets:expr, |$n:ident| $call:expr) => {
        match $packets {
            0 | 1 => {
                const $n: usize = 1;
                $call
            }
            2..=16 => {
                const $n: usize = 16;
                $call
            }
            17..=128 => {
                const $n: usize = 128;
                $call
            }
            _ => {
                const $n: usize = 1024;
                $call
            }
        }
    };
}
pub(crate) use with_descriptors;

/// Wait for an engine's state. Python goes on meanwhile.
#[inline]
pub fn lock<'a, S>(py: Python<'_>, state: &'a Mutex<S>) -> PyResult<MutexGuard<'a, S>> {
    state.lock_py_attached(py).map_err(poisoned)
}

/// The error for a lock whose last holder panicked. An `OSError`, as for any other output
/// that doesn't work any more.
pub fn poisoned<E>(_: E) -> PyErr {
    PyOSError::new_err("engine lock poisoned")
}

/// What went out, and how often that failed.
#[derive(Clone, Copy, Default, Debug, PartialEq)]
pub struct Counters {
    pub datagrams: u64,
    pub bytes: u64,
    pub errors: u64,
}
impl Counters {
    pub fn all(self) -> (u64, u64, u64) {
        (self.datagrams, self.bytes, self.errors)
    }
}

/// One receiver, or one broadcast address, and the transport to it.
pub struct Output<T: DatagramTransport> {
    pub transport: T,
    pub destination: SocketAddrV4,
    pub counters: Counters,
    pub closed: bool,
}
impl Output<Transport> {
    /// See `Transport::open` for the last three.
    pub fn open(
        receiver: SocketAddrV4,
        mode: &str,
        backend: &str,
        batch_size: usize,
    ) -> PyResult<Self> {
        let destinations = Destinations::Receiver(receiver);
        let transport = Transport::open(destinations, false, mode, backend, batch_size)?;
        Ok(Self::new(transport, receiver))
    }
}
impl<T: DatagramTransport> Output<T> {
    pub fn new(transport: T, destination: SocketAddrV4) -> Self {
        Self {
            transport,
            destination,
            counters: Counters::default(),
            closed: false,
        }
    }

    pub fn check_open(&self) -> PyResult<()> {
        if self.closed {
            return Err(PyRuntimeError::new_err("sender closed"));
        }
        Ok(())
    }

    pub fn connected(&self) -> bool {
        !self.closed && self.transport.connected()
    }

    pub fn close(&mut self) {
        self.transport.close();
        self.closed = true;
    }

    /// Send every packet of one frame, or fail.
    pub fn send_frame<P: AsRef<[u8]>>(&mut self, packets: &[P]) -> io::Result<()> {
        self.send_before(&mut Deadline::of_frame(), packets)
    }

    /// Send every packet, or fail. Allocates nothing: the descriptors are on the stack.
    pub fn send_before<P: AsRef<[u8]>>(
        &mut self,
        deadline: &mut Deadline,
        packets: &[P],
    ) -> io::Result<()> {
        let sent = with_descriptors!(packets.len(), |N| self
            .send_chunks::<N, P>(deadline, packets));
        if sent.is_err() {
            self.counters.errors += 1;
        }
        sent
    }

    fn send_chunks<const N: usize, P: AsRef<[u8]>>(
        &mut self,
        deadline: &mut Deadline,
        packets: &[P],
    ) -> io::Result<()> {
        let mut datagrams: [Datagram<'_>; N] = std::array::from_fn(|_| Datagram {
            bytes: &[],
            destination: self.destination,
        });
        for chunk in packets.chunks(N) {
            for (datagram, packet) in datagrams.iter_mut().zip(chunk) {
                datagram.bytes = packet.as_ref();
            }
            let accepted = self
                .transport
                .send_batch(&datagrams[..chunk.len()], deadline)?;
            self.counters.datagrams += accepted as u64;
            self.counters.bytes += chunk[..accepted]
                .iter()
                .map(|packet| packet.as_ref().len() as u64)
                .sum::<u64>();
            if accepted != chunk.len() {
                return Err(io::Error::new(io::ErrorKind::TimedOut, "partial UDP frame"));
            }
        }
        Ok(())
    }
}

#[cfg(test)]
#[path = "../tests/output.rs"]
mod tests;
