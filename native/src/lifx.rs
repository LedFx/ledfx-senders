//! Frames for LIFX strips and tiles over UDP, paced by the light's acknowledgements.
//! Finding the light, its power and its layout stay outside.
//! By the maker's https://lan.developer.lifx.com/docs/introduction, and the pace by lifx-async.
use crate::{
    clock::{Clock, due_after, python_clock},
    destination::SocketDestination,
    encoders::{Channels, SendError},
    input::Input,
    output::{Output, lock},
    pace::{self, Sends},
    transport::{DatagramTransport, LetGo, Transport, os_error},
};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::{
    io,
    ops::Range,
    sync::Mutex,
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
/// counts as waiting. A light that never answers gets two frames a second. `service` is
/// to be called as often.
const FRAMES_IN_FLIGHT: usize = 2;
const ACKNOWLEDGEMENT_TIMEOUT: Duration = Duration::from_secs(1);

/// A colour as LIFX takes it: hue, saturation, brightness and colour temperature.
/// Hue is a 65536th of the circle, and the next two go to 65535, each rounded:
/// <https://lan.developer.lifx.com/docs/representing-color-with-hsbk>.
fn color(rgb: [u8; 3]) -> [u8; COLOR_BYTES] {
    let [red, green, blue] = rgb.map(u32::from);
    let brightness = red.max(green).max(blue);
    let spread = brightness - red.min(green).min(blue);
    // Red, green and blue are at 0, 2 and 4 sixths of the circle. From the largest
    // level, the hue is up to a sixth away, towards the larger one of the others.
    // Counted in sixths of `spread`, and a circle further on so as not to go below 0.
    let hue = if spread == 0 {
        0
    } else if brightness == red {
        6 * spread + green - blue
    } else if brightness == green {
        8 * spread + blue - red
    } else {
        10 * spread + red - green
    };
    // Gray has no hue and no saturation, and black must not divide by 0.
    let hue = rounded(hue << 16, 6 * spread.max(1));
    let saturation = rounded(spread * 0xFFFF, brightness.max(1));
    let fields = [
        hue as u16, // without the whole circles
        saturation as u16,
        (brightness * (0xFFFF / 0xFF)) as u16,
        KELVIN,
    ];
    let mut bytes = [0; COLOR_BYTES];
    for (to, field) in bytes.as_chunks_mut::<2>().0.iter_mut().zip(fields) {
        *to = field.to_le_bytes();
    }
    bytes
}

fn rounded(number: u32, divisor: u32) -> u32 {
    (number + divisor / 2) / divisor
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

    fn darken(&mut self) {
        for (packet, leds) in self.bytes.iter_mut().zip(&self.leds) {
            if !leds.is_empty() {
                for led in packet[self.colors_at..].as_chunks_mut::<COLOR_BYTES>().0 {
                    // All but the color temperature.
                    led[..6].fill(0);
                }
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

/// The frames whose acknowledgement is still to come. While too many are, the light is
/// behind, and only the newest frame is kept for later.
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
    fn is_full(&mut self, now: Instant, timeout: Duration) -> bool {
        self.frames
            .retain(|frame| now.duration_since(frame.1) <= timeout);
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
    /// The newest frame, and whether it did not go out.
    newest: Vec<u8>,
    waiting: bool,
    output: Output<T>,
    clock: Clock,
}
impl<T: DatagramTransport> State<T> {
    /// Send the snapshot in `channels`, or drop it and return false if the light
    /// is behind.
    fn send(&mut self, now: Instant) -> Result<bool, SendError> {
        let pixels = self.channels.convert().map_err(SendError::Frame)?;
        self.newest.clear();
        self.newest.extend_from_slice(pixels);
        self.waiting = true;
        self.send_newest(now, ACKNOWLEDGEMENT_TIMEOUT)
            .map_err(SendError::Transport)
    }

    fn send_newest(&mut self, now: Instant, timeout: Duration) -> io::Result<bool> {
        self.output
            .transport
            .receive(&mut |datagram| self.in_flight.take_answer(datagram))
            .inspect_err(|_| self.in_flight.frames.clear())?;
        if self.in_flight.is_full(now, timeout) {
            return Ok(false);
        }
        self.packets.fill(&self.newest);
        let acknowledged = self.packets.number(&mut self.next_sequence);
        self.output
            .send_frame(&self.packets.bytes)
            // A light that is gone answers no more: the first frame after it is
            // back must not wait for those before.
            .inspect_err(|_| self.in_flight.frames.clear())?;
        self.in_flight.add(acknowledged, now);
        self.waiting = false;
        Ok(true)
    }

    /// Send the newest frame if it did not go out, because the light was behind or gone. It
    /// keeps a picture without being told again. With `again` the frame counts as one that
    /// did not go out.
    fn service(&mut self, now: Instant, again: bool) -> io::Result<bool> {
        self.waiting |= again && !self.newest.is_empty();
        if !self.waiting || self.output.closed {
            return Ok(false);
        }
        self.send_newest(now, due_after(ACKNOWLEDGEMENT_TIMEOUT))
    }

    /// The dark picture goes out also to a light that is behind.
    fn close(&mut self, blackout: bool) {
        if blackout && !self.output.closed {
            self.packets.darken();
            self.packets.number(&mut self.next_sequence);
            // The light may be off already. The counters have the error.
            let _ = self.output.send_frame(&self.packets.bytes);
        }
        self.output.close();
    }
}

impl Sends for State<Transport> {
    fn keep_gil(&mut self, let_go: Option<LetGo>) {
        self.output.transport.keep_gil(let_go);
    }
}

#[pyclass]
pub struct LifxEngine {
    inner: Mutex<State<Transport>>,
    channels: usize,
}
impl LifxEngine {
    fn send_input(&self, py: Python<'_>, mut input: Input, kind: u8) -> PyResult<bool> {
        let result = {
            let mut state = input.lock(py, &self.inner)?;
            state.output.check_open()?;
            state.channels.snapshot(py, &input, kind, self.channels)?;
            let state = &mut *state;
            pace::work(py, state, self.channels, |state| {
                state.send(state.clock.at(Instant::now()))
            })
        };
        input.release(py);
        Ok(result?)
    }
}
#[pymethods]
impl LifxEngine {
    #[new]
    #[pyo3(signature=(destination, serial, source, tile_size, pixel_count, source_pixels, mode="socket", backend="batched", batch_size=64, override_destination=None, clock=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        destination: SocketDestination,
        serial: Serial,
        source: u32,
        tile_size: Option<(u8, u8)>,
        pixel_count: usize,
        source_pixels: Option<Vec<Option<usize>>>,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let receiver = destination.receiver(override_destination)?;
        let sources = source_pixels.unwrap_or_else(|| (0..pixel_count).map(Some).collect());
        let shape = tile_size.map_or(Shape::Strip, |(width, height)| Shape::Tiles {
            width,
            height,
        });
        let packets = Packets::new(serial, source, shape, pixel_count, sources)
            .map_err(PyValueError::new_err)?;
        let output = Output::open(receiver, mode, backend, batch_size)?;
        Ok(Self {
            channels: pixel_count * 3,
            inner: Mutex::new(State {
                packets,
                in_flight: InFlight {
                    source: source.to_le_bytes(),
                    frames: Vec::new(),
                },
                next_sequence: 0,
                channels: Channels::default(),
                newest: Vec::new(),
                waiting: false,
                output,
                clock: Clock::new(clock.map(python_clock)),
            }),
        })
    }
    /// Send a frame as `Input::common` takes it. None for another: nothing was done.
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<Option<bool>> {
        let Some((input, kind)) = Input::common(frame, self.channels, Some(3)) else {
            return Ok(None);
        };
        self.send_input(py, input, kind).map(Some)
    }
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let input = Input::new(frame)?;
        let kind = input.kind().unwrap_or(2);
        self.send_input(py, input, kind)
    }
    fn connect(&self, py: Python<'_>) -> PyResult<()> {
        let output = &mut lock(py, &self.inner)?.output;
        output.check_open()?;
        py.detach(|| output.transport.connect()).map_err(os_error)
    }
    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        let state = &mut *lock(py, &self.inner)?;
        pace::work(py, state, self.channels, |state| {
            state.service(state.clock.at(Instant::now()), now)
        })
        .map_err(os_error)
    }
    fn close(&self, py: Python<'_>, blackout: bool) -> PyResult<()> {
        let state = &mut *lock(py, &self.inner)?;
        py.detach(|| state.close(blackout));
        Ok(())
    }
    #[getter]
    fn connected(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(lock(py, &self.inner)?.output.connected())
    }
    #[getter]
    fn closed(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(lock(py, &self.inner)?.output.closed)
    }
    fn captures(&self, py: Python<'_>) -> PyResult<Vec<(Vec<u8>, String)>> {
        Ok(lock(py, &self.inner)?.output.transport.captures())
    }
    fn _test_hold_lock(
        &self,
        py: Python<'_>,
        gate: &crate::test_gate::TestLockGate,
    ) -> PyResult<()> {
        gate.hold_lock(py, &self.inner)
    }
}

#[cfg(test)]
#[path = "../tests/lifx.rs"]
mod tests;

#[cfg(fuzzing)]
#[path = "../fuzz/python/lifx.rs"]
pub mod fuzz;
