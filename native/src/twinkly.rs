//! Twinkly's real-time frames over UDP. HTTP login, mode and pace stay outside.
use crate::{
    buffer::NumericPolicy,
    destination::SocketDestination,
    encoders::{Channels, error},
    sender::Transport,
    transport::{Datagram, DatagramTransport, os_error},
};
use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
    sync::MutexExt,
    types::{PyBytes, PyMemoryView},
};
use std::{
    io,
    net::SocketAddrV4,
    ops::Range,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

type Token = [u8; 8];
/// Every version has its number first, then the token.
const TOKEN: Range<usize> = 1..9;
/// Version 3 cuts a frame into fragments of this many bytes, a whole number of
/// RGB and of RGBW LEDs, and counts them in one byte.
const FRAGMENT_BYTES: usize = 900;
const MAX_FRAGMENTS: usize = 256;
const MAX_DATAGRAM: usize = 65507;

/// For each byte of an LED on the wire, the channel of its pixel.
#[derive(Clone, Copy)]
enum ChannelOrder {
    Three([usize; 3]),
    Four([usize; 4]),
}
impl ChannelOrder {
    fn new(order: &[usize]) -> Result<Self, &'static str> {
        if !(0..order.len()).all(|channel| order.contains(&channel)) {
            return Err("channel_order must name every channel once");
        }
        if let Ok(order) = order.try_into() {
            Ok(Self::Three(order))
        } else if let Ok(order) = order.try_into() {
            Ok(Self::Four(order))
        } else {
            Err("channel_order must have 3 or 4 channels")
        }
    }
    fn channels(self) -> usize {
        match self {
            Self::Three(_) => 3,
            Self::Four(_) => 4,
        }
    }
}

/// Fill the LEDs, each from its source pixel. Sources may repeat and skip pixels.
fn gather<const N: usize>(pixels: &[u8], sources: &[usize], order: [usize; N], leds: &mut [u8]) {
    let pixels = pixels.as_chunks::<N>().0;
    for (led, &source) in leds.as_chunks_mut::<N>().0.iter_mut().zip(sources) {
        let pixel = &pixels[source];
        *led = order.map(|channel| pixel[channel]);
    }
}

/// A frame's datagrams, with their headers already written.
struct Datagrams {
    packets: Vec<Vec<u8>>,
    header_bytes: usize,
    leds_per_packet: usize,
    pixel_count: usize,
    sources: Vec<usize>,
    order: ChannelOrder,
}
impl Datagrams {
    fn new(
        version: u8,
        token: Token,
        pixel_count: usize,
        sources: Vec<usize>,
        order: ChannelOrder,
    ) -> Result<Self, &'static str> {
        if sources.is_empty() || sources.iter().any(|&source| source >= pixel_count) {
            return Err("source_pixels must name pixels of the frame");
        }
        let leds = sources.len();
        let frame_bytes = leds * order.channels();
        // What follows the token, for each datagram.
        let (tails, packet_bytes): (Vec<Vec<u8>>, usize) = match version {
            1 => {
                let count = u8::try_from(leds).map_err(|_| "version 1 takes at most 255 LEDs")?;
                (vec![vec![count]], frame_bytes)
            }
            2 => (vec![vec![0]], frame_bytes),
            3 => {
                let fragments = frame_bytes.div_ceil(FRAGMENT_BYTES);
                if fragments > MAX_FRAGMENTS {
                    return Err("version 3 takes at most 256 fragments");
                }
                let tails = (0..fragments).map(|i| vec![0, 0, i as u8]).collect();
                (tails, FRAGMENT_BYTES)
            }
            _ => return Err("version must be 1, 2 or 3"),
        };
        let header_bytes = TOKEN.end + tails[0].len();
        if version == 2 && header_bytes + frame_bytes > MAX_DATAGRAM {
            return Err("version 2 takes at most one datagram of LEDs");
        }
        let packets = tails
            .iter()
            .enumerate()
            .map(|(i, tail)| {
                let mut packet = vec![version];
                packet.extend_from_slice(&token);
                packet.extend_from_slice(tail);
                let body = packet_bytes.min(frame_bytes - i * packet_bytes);
                packet.resize(header_bytes + body, 0);
                packet
            })
            .collect();
        Ok(Self {
            packets,
            header_bytes,
            leds_per_packet: packet_bytes / order.channels(),
            pixel_count,
            sources,
            order,
        })
    }
    fn set_token(&mut self, token: Token) {
        for packet in &mut self.packets {
            packet[TOKEN].copy_from_slice(&token);
        }
    }
    fn fill(&mut self, pixels: &[u8]) {
        let fragments = self.sources.chunks(self.leds_per_packet);
        for (packet, sources) in self.packets.iter_mut().zip(fragments) {
            let leds = &mut packet[self.header_bytes..];
            match self.order {
                ChannelOrder::Three(order) => gather(pixels, sources, order, leds),
                ChannelOrder::Four(order) => gather(pixels, sources, order, leds),
            }
        }
    }
}

struct State<T: DatagramTransport> {
    datagrams: Datagrams,
    channels: Channels,
    transport: T,
    destination: SocketAddrV4,
    closed: bool,
}
impl<T: DatagramTransport> State<T> {
    /// Send the snapshot in `channels`. The packets change only once every
    /// channel is valid.
    fn send(&mut self) -> Result<(), SendError> {
        let pixels = self
            .channels
            .convert(NumericPolicy::Clip)
            .map_err(SendError::Frame)?;
        self.datagrams.fill(pixels);
        let datagrams: Vec<Datagram<'_>> = self
            .datagrams
            .packets
            .iter()
            .map(|packet| Datagram {
                bytes: packet,
                destination: self.destination,
            })
            .collect();
        let deadline = Instant::now() + Duration::from_millis(200);
        let accepted = self
            .transport
            .send_batch(&datagrams, deadline)
            .map_err(SendError::Transport)?;
        if accepted < datagrams.len() {
            return Err(SendError::Transport(io::Error::new(
                io::ErrorKind::TimedOut,
                "Twinkly frame not completely accepted",
            )));
        }
        Ok(())
    }
}

#[derive(Debug)]
enum SendError {
    Frame(&'static str),
    Transport(io::Error),
}

#[pyclass]
pub struct TwinklyEngine {
    inner: Mutex<State<Transport>>,
}
impl TwinklyEngine {
    fn lock(&self, py: Python<'_>) -> PyResult<MutexGuard<'_, State<Transport>>> {
        self.inner
            .lock_py_attached(py)
            .map_err(|_| PyRuntimeError::new_err("engine lock poisoned"))
    }
    fn lock_open(&self, py: Python<'_>) -> PyResult<MutexGuard<'_, State<Transport>>> {
        let state = self.lock(py)?;
        if state.closed {
            return Err(PyRuntimeError::new_err("sender closed"));
        }
        Ok(state)
    }
}
#[pymethods]
impl TwinklyEngine {
    #[new]
    #[pyo3(signature=(destination, version, token, pixel_count, source_pixels, channel_order, mode="socket"))]
    fn new(
        destination: SocketDestination,
        version: u8,
        token: Token,
        pixel_count: usize,
        source_pixels: Vec<usize>,
        channel_order: Vec<usize>,
        mode: &str,
    ) -> PyResult<Self> {
        let destination = destination.ipv4("invalid IPv4 destination")?;
        if destination.port() == 0 {
            return Err(PyValueError::new_err("invalid port"));
        }
        let datagrams = ChannelOrder::new(&channel_order)
            .and_then(|order| Datagrams::new(version, token, pixel_count, source_pixels, order))
            .map_err(PyValueError::new_err)?;
        let transport = Transport::to_receiver(mode, destination, true, datagrams.packets.len())?;
        Ok(Self {
            inner: Mutex::new(State {
                datagrams,
                channels: Channels::default(),
                transport,
                destination,
                closed: false,
            }),
        })
    }
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>, kind: u8) -> PyResult<()> {
        let view = PyMemoryView::from(frame)?;
        let result = {
            let mut state = self.lock_open(py)?;
            let count = state.datagrams.pixel_count * state.datagrams.order.channels();
            state.channels.snapshot(py, &view, kind, count)?;
            let state = &mut *state;
            py.detach(|| state.send())
        };
        drop(view);
        result.map_err(|e| match e {
            SendError::Frame(message) => error(message),
            SendError::Transport(e) => os_error(e),
        })
    }
    fn set_token(&self, py: Python<'_>, token: Token) -> PyResult<()> {
        self.lock_open(py)?.datagrams.set_token(token);
        Ok(())
    }
    fn close(&self, py: Python<'_>) -> PyResult<()> {
        let mut state = self.lock(py)?;
        let state = &mut *state;
        py.detach(|| {
            state.transport.close();
            state.closed = true;
        });
        Ok(())
    }
    #[getter]
    fn closed(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(self.lock(py)?.closed)
    }
    fn captures(&self, py: Python<'_>) -> PyResult<Vec<(Py<PyBytes>, String)>> {
        let packets = match &self.lock(py)?.transport {
            Transport::Memory(memory) => memory.packets.clone(),
            Transport::Socket(_) => Vec::new(),
        };
        Ok(packets
            .into_iter()
            .map(|(packet, address)| (PyBytes::new(py, &packet).unbind(), address))
            .collect())
    }
    fn _test_hold_lock(
        &self,
        py: Python<'_>,
        gate: &crate::test_gate::TestLockGate,
    ) -> PyResult<()> {
        let shared = std::sync::Arc::clone(&gate.shared);
        py.detach(|| {
            let guard = self
                .inner
                .try_lock()
                .map_err(|_| "engine must be idle before test gate")?;
            let result = shared.hold();
            drop(guard);
            result
        })
        .map_err(PyRuntimeError::new_err)
    }
}

#[cfg(test)]
#[path = "../tests/twinkly.rs"]
mod tests;
