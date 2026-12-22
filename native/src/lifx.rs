//! Frames for LIFX strips and tiles over UDP, paced by the light's acknowledgements.
//! Finding the light, its power and its layout stay outside.
use crate::{
    buffer::NumericPolicy,
    destination::SocketDestination,
    encoders::{Channels, SendError},
    sender::Transport,
    transport::DatagramTransport,
};
use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
    sync::MutexExt,
    types::{PyBytes, PyMemoryView},
};
use std::{
    net::SocketAddrV4,
    ops::Range,
    sync::{Mutex, MutexGuard},
    time::{Duration, Instant},
};

type Serial = [u8; 6];

const HEADER_BYTES: usize = 36;
const SOURCE: Range<usize> = 4..8;
const FLAGS: usize = 22;
const ACK_REQUIRED: u8 = 2;
const SEQUENCE: usize = 23;
const MESSAGE_TYPE: Range<usize> = 32..34;

const ACKNOWLEDGEMENT: u16 = 45;
const SET_EXTENDED_COLOR_ZONES: u16 = 510;
const SET_64: u16 = 715;
const COPY_FRAME_BUFFER: u16 = 716;

const COLOR_BYTES: usize = 8;
const ZONES_PER_PACKET: usize = 82;
const PIXELS_PER_PACKET: usize = 64;
/// White of 3500 kelvin, the colour temperature every colour is sent with.
const KELVIN: u16 = 3500;

/// How many frames may wait for their acknowledgement, and for how long one
/// counts as waiting. A light that never answers gets two frames a second.
const FRAMES_IN_FLIGHT: usize = 2;
const ACKNOWLEDGEMENT_TIMEOUT: Duration = Duration::from_secs(1);

/// A colour as LIFX takes it: hue, saturation, brightness and colour
/// temperature. In f32, step for step as LedFx computed it with NumPy.
fn color(rgb: [u8; 3]) -> [u8; COLOR_BYTES] {
    let [r, g, b] = rgb.map(|level| f32::from(level) / 255.0);
    let brightness = r.max(g).max(b);
    let spread = brightness - r.min(g).min(b);
    // In sixths of the colour circle.
    let hue = if spread == 0.0 {
        0.0
    } else if brightness == b {
        (r - g) / spread + 4.0
    } else if brightness == g {
        (b - r) / spread + 2.0
    } else if g < b {
        (g - b) / spread + 6.0
    } else {
        (g - b) / spread
    };
    let saturation = if spread == 0.0 {
        0.0
    } else {
        spread / brightness
    };
    let [h, s, v] =
        [hue / 6.0, saturation, brightness].map(|share| ((share * 65535.0) as u16).to_le_bytes());
    let k = KELVIN.to_le_bytes();
    [h[0], h[1], s[0], s[1], v[0], v[1], k[0], k[1]]
}

/// What the light's LEDs form.
#[derive(Clone, Copy)]
enum Shape {
    Strip,
    /// Every tile of a chain has the same size.
    Tiles {
        width: u8,
        height: u8,
    },
}

/// A frame's packets, with all but the colours and sequence numbers written.
struct Packets {
    bytes: Vec<Vec<u8>>,
    /// For each packet, the LEDs whose colours it carries: none for a copy.
    leds: Vec<Range<usize>>,
    /// Where the colours start in a packet that has them.
    colors_at: usize,
    /// The packet the light acknowledges.
    acknowledged: usize,
    /// For each LED, its pixel in the frame, or None for one that stays dark.
    sources: Vec<Option<usize>>,
    pixel_count: usize,
}
impl Packets {
    fn new(
        serial: Serial,
        source: u32,
        shape: Shape,
        pixel_count: usize,
        sources: Vec<Option<usize>>,
    ) -> Result<Self, &'static str> {
        if sources.is_empty() || sources.iter().flatten().any(|&pixel| pixel >= pixel_count) {
            return Err("source_pixels must name pixels of the frame");
        }
        let mut packets = Self {
            bytes: Vec::new(),
            leds: Vec::new(),
            colors_at: 0,
            acknowledged: 0,
            sources,
            pixel_count,
        };
        let header = |message_type| header(serial, source, message_type);
        match shape {
            Shape::Strip => packets.add_zones(&header(SET_EXTENDED_COLOR_ZONES))?,
            Shape::Tiles { width, height } => {
                packets.add_tiles(&header(SET_64), &header(COPY_FRAME_BUFFER), width, height)?;
            }
        }
        packets.bytes[packets.acknowledged][FLAGS] |= ACK_REQUIRED;
        Ok(packets)
    }

    fn add_zones(&mut self, header: &[u8]) -> Result<(), &'static str> {
        let zones = self.sources.len();
        if zones > usize::from(u16::MAX) {
            return Err("a strip has at most 65535 zones");
        }
        for start in (0..zones).step_by(ZONES_PER_PACKET) {
            let leds = start..zones.min(start + ZONES_PER_PACKET);
            let [low, high] = (start as u16).to_le_bytes();
            // The fade's 4 bytes, "apply now", the first zone, the number of zones.
            let fields = [0, 0, 0, 0, 1, low, high, leds.len() as u8];
            self.add(header, &fields, ZONES_PER_PACKET, leds);
        }
        Ok(())
    }

    /// A tile of up to 64 pixels is one message. A larger one is drawn out of
    /// sight, in whole rows, and then copied to where it shows.
    fn add_tiles(
        &mut self,
        set_64: &[u8],
        copy: &[u8],
        width: u8,
        height: u8,
    ) -> Result<(), &'static str> {
        let (columns, rows) = (usize::from(width), usize::from(height));
        if columns == 0 || columns > PIXELS_PER_PACKET || rows == 0 {
            return Err("a tile has 1 to 64 columns and 1 to 255 rows");
        }
        let pixels = columns * rows;
        let tiles = self.sources.len() / pixels;
        if !self.sources.len().is_multiple_of(pixels) {
            return Err("source_pixels must fill whole tiles");
        }
        if tiles > usize::from(u8::MAX) {
            return Err("a chain has at most 255 tiles");
        }
        let is_large = pixels > PIXELS_PER_PACKET;
        for tile in 0..tiles {
            let first_led = tile * pixels;
            for row in (0..rows).step_by(PIXELS_PER_PACKET / columns) {
                let end = rows.min(row + PIXELS_PER_PACKET / columns);
                let leds = first_led + row * columns..first_led + end * columns;
                // The tile, how many tiles, the buffer, x, y, the width, the fade.
                let buffer = u8::from(is_large);
                let fields = [tile as u8, 1, buffer, 0, row as u8, width, 0, 0, 0, 0];
                self.add(set_64, &fields, PIXELS_PER_PACKET, leds);
            }
            if is_large {
                // The tile, how many tiles, from buffer 1 to buffer 0, both
                // corners, the size, the fade and a reserved byte.
                let fields = [
                    tile as u8, 1, 1, 0, 0, 0, 0, 0, width, height, 0, 0, 0, 0, 0,
                ];
                self.bytes.push([copy, &fields].concat());
                self.leds.push(0..0);
            }
        }
        if is_large {
            // The frame shows once its last copy is done.
            self.acknowledged = self.bytes.len() - 1;
        }
        Ok(())
    }

    /// Add a message that always has room for `room` colours, dark at first.
    fn add(&mut self, header: &[u8], fields: &[u8], room: usize, leds: Range<usize>) {
        let mut packet = [header, fields].concat();
        self.colors_at = packet.len();
        packet.extend_from_slice(&color([0; 3]).repeat(room));
        self.bytes.push(packet);
        self.leds.push(leds);
    }

    fn fill(&mut self, pixels: &[u8]) {
        let pixels = pixels.as_chunks::<3>().0;
        for (packet, leds) in self.bytes.iter_mut().zip(&self.leds) {
            let sources = &self.sources[leds.clone()];
            if sources.is_empty() {
                continue;
            }
            let colors = packet[self.colors_at..].as_chunks_mut::<COLOR_BYTES>().0;
            for (led, source) in colors.iter_mut().zip(sources) {
                *led = color(source.map_or([0; 3], |pixel| pixels[pixel]));
            }
        }
    }

    /// Number the packets on from `next`. Returns the acknowledged one's number.
    fn number(&mut self, next: &mut u8) -> u8 {
        for packet in &mut self.bytes {
            packet[SEQUENCE] = *next;
            *next = next.wrapping_add(1);
        }
        self.bytes[self.acknowledged][SEQUENCE]
    }
}

fn header(serial: Serial, source: u32, message_type: u16) -> Vec<u8> {
    let bytes = match message_type {
        SET_EXTENDED_COLOR_ZONES => 8 + ZONES_PER_PACKET * COLOR_BYTES,
        SET_64 => 10 + PIXELS_PER_PACKET * COLOR_BYTES,
        _ => 15,
    } + HEADER_BYTES;
    let mut header = vec![0; HEADER_BYTES];
    header[0..2].copy_from_slice(&(bytes as u16).to_le_bytes());
    // Protocol 1024, with the flag that says a target follows.
    header[2..4].copy_from_slice(&0x1400u16.to_le_bytes());
    header[SOURCE].copy_from_slice(&source.to_le_bytes());
    header[8..14].copy_from_slice(&serial);
    header[MESSAGE_TYPE].copy_from_slice(&message_type.to_le_bytes());
    header
}

/// The frames whose acknowledgement is still to come. A frame is dropped, never
/// kept for later, while too many are: the light is behind.
struct InFlight {
    source: [u8; 4],
    frames: Vec<(u8, Instant)>,
}
impl InFlight {
    fn take_answer(&mut self, datagram: &[u8]) {
        if datagram.len() >= HEADER_BYTES
            && datagram[MESSAGE_TYPE] == ACKNOWLEDGEMENT.to_le_bytes()
            && datagram[SOURCE] == self.source
        {
            self.frames.retain(|frame| frame.0 != datagram[SEQUENCE]);
        }
    }
    fn is_full(&mut self, now: Instant) -> bool {
        self.frames
            .retain(|frame| now.duration_since(frame.1) <= ACKNOWLEDGEMENT_TIMEOUT);
        self.frames.len() >= FRAMES_IN_FLIGHT
    }
    fn add(&mut self, sequence: u8, now: Instant) {
        // The numbers start again after 255: one still waiting is forgotten.
        self.frames.retain(|frame| frame.0 != sequence);
        self.frames.push((sequence, now));
    }
}

struct State<T: DatagramTransport> {
    packets: Packets,
    in_flight: InFlight,
    next_sequence: u8,
    channels: Channels,
    transport: T,
    destination: SocketAddrV4,
    closed: bool,
}
impl<T: DatagramTransport> State<T> {
    /// Send the snapshot in `channels`, or drop it and return false if the light
    /// is behind.
    fn send(&mut self, now: Instant) -> Result<bool, SendError> {
        let pixels = self
            .channels
            .convert(NumericPolicy::Clip)
            .map_err(SendError::Frame)?;
        self.transport
            .receive(&mut |datagram| self.in_flight.take_answer(datagram))
            .inspect_err(|_| self.in_flight.frames.clear())
            .map_err(SendError::Transport)?;
        if self.in_flight.is_full(now) {
            return Ok(false);
        }
        self.packets.fill(pixels);
        let acknowledged = self.packets.number(&mut self.next_sequence);
        self.transport
            .send_frame(&self.packets.bytes, self.destination)
            // A light that is gone answers no more: the first frame after it is
            // back must not wait for those before.
            .inspect_err(|_| self.in_flight.frames.clear())
            .map_err(SendError::Transport)?;
        self.in_flight.add(acknowledged, now);
        Ok(true)
    }
}

#[pyclass]
pub struct LifxEngine {
    inner: Mutex<State<Transport>>,
}
impl LifxEngine {
    fn lock(&self, py: Python<'_>) -> PyResult<MutexGuard<'_, State<Transport>>> {
        self.inner
            .lock_py_attached(py)
            .map_err(|_| PyRuntimeError::new_err("engine lock poisoned"))
    }
}
#[pymethods]
impl LifxEngine {
    #[new]
    #[pyo3(signature=(destination, serial, source, tile_size, pixel_count, source_pixels, mode="socket"))]
    fn new(
        destination: SocketDestination,
        serial: Serial,
        source: u32,
        tile_size: Option<(u8, u8)>,
        pixel_count: usize,
        source_pixels: Vec<Option<usize>>,
        mode: &str,
    ) -> PyResult<Self> {
        let destination = destination.ipv4("invalid IPv4 destination")?;
        if destination.port() == 0 {
            return Err(PyValueError::new_err("invalid port"));
        }
        let shape = tile_size.map_or(Shape::Strip, |(width, height)| Shape::Tiles {
            width,
            height,
        });
        let packets = Packets::new(serial, source, shape, pixel_count, source_pixels)
            .map_err(PyValueError::new_err)?;
        let batch_size = packets.bytes.len().min(1024);
        let transport = Transport::to_receiver(mode, destination, true, batch_size)?;
        Ok(Self {
            inner: Mutex::new(State {
                packets,
                in_flight: InFlight {
                    source: source.to_le_bytes(),
                    frames: Vec::new(),
                },
                next_sequence: 0,
                channels: Channels::default(),
                transport,
                destination,
                closed: false,
            }),
        })
    }
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>, kind: u8) -> PyResult<bool> {
        let view = PyMemoryView::from(frame)?;
        let result = {
            let mut state = self.lock(py)?;
            if state.closed {
                return Err(PyRuntimeError::new_err("sender closed"));
            }
            let count = state.packets.pixel_count * 3;
            state.channels.snapshot(py, &view, kind, count)?;
            let state = &mut *state;
            py.detach(|| state.send(Instant::now()))
        };
        drop(view);
        Ok(result?)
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
#[path = "../tests/lifx.rs"]
mod tests;
