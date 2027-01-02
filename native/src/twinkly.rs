//! Twinkly's real-time frames over UDP. HTTP login, mode and pace stay outside.
//! By https://github.com/scrool/xled-docs, as the maker describes nothing.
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

type Token = [u8; 8];
/// Every version has its number first, then the token.
const TOKEN: Range<usize> = 1..9;
/// Version 3 cuts a frame into fragments of this many bytes, a whole number of
/// RGB and of RGBW LEDs, and counts them in one byte.
const FRAGMENT_BYTES: usize = 900;
const MAX_FRAGMENTS: usize = 256;
const MAX_DATAGRAM: usize = 65507;
/// A light leaves its real-time mode "after some time without any UDP datagrams". The
/// description doesn't say how long that is.
const SERVICE_INTERVAL: Duration = Duration::from_secs(1);

/// The LEDs of a light, by the profile that it reports. On the wire white comes first.
#[derive(Clone, Copy, PartialEq)]
enum Profile {
    Rgb,
    Rgbw,
}
impl Profile {
    fn new(channels: usize) -> Result<Self, &'static str> {
        match channels {
            3 => Ok(Self::Rgb),
            4 => Ok(Self::Rgbw),
            _ => Err("an LED has 3 or 4 channels"),
        }
    }
    fn channels(self) -> usize {
        match self {
            Self::Rgb => 3,
            Self::Rgbw => 4,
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
    sources: Vec<usize>,
    profile: Profile,
    /// Whether the LEDs are the frame as it is.
    copied: bool,
}
impl Datagrams {
    fn new(
        version: u8,
        token: Token,
        pixel_count: usize,
        sources: Vec<usize>,
        profile: Profile,
    ) -> Result<Self, &'static str> {
        if sources.is_empty() || sources.iter().any(|&source| source >= pixel_count) {
            return Err("source_pixels must name pixels of the frame");
        }
        let leds = sources.len();
        let frame_bytes = leds * profile.channels();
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
            leds_per_packet: packet_bytes / profile.channels(),
            copied: profile == Profile::Rgb && sources.iter().copied().eq(0..pixel_count),
            sources,
            profile,
        })
    }
    fn set_token(&mut self, token: Token) {
        for packet in &mut self.packets {
            packet[TOKEN].copy_from_slice(&token);
        }
    }
    fn fill(&mut self, pixels: &[u8]) {
        if self.copied {
            let bodies = self.packets.iter_mut();
            let pieces = pixels.chunks(self.leds_per_packet * self.profile.channels());
            for (packet, piece) in bodies.zip(pieces) {
                packet[self.header_bytes..].copy_from_slice(piece);
            }
            return;
        }
        let fragments = self.sources.chunks(self.leds_per_packet);
        for (packet, sources) in self.packets.iter_mut().zip(fragments) {
            let leds = &mut packet[self.header_bytes..];
            match self.profile {
                Profile::Rgb => gather(pixels, sources, [0, 1, 2], leds),
                Profile::Rgbw => gather(pixels, sources, [3, 0, 1, 2], leds),
            }
        }
    }
    fn darken(&mut self) {
        for packet in &mut self.packets {
            packet[self.header_bytes..].fill(0);
        }
    }
}

struct State<T: DatagramTransport> {
    datagrams: Datagrams,
    channels: Channels,
    output: Output<T>,
    clock: Clock,
    /// Whether the packets have a picture that has not gone out, or only in part.
    unsent: bool,
    /// When a whole picture last went out.
    last: Option<Instant>,
}
impl<T: DatagramTransport> State<T> {
    /// Send the snapshot in `channels`. The packets change only once every
    /// channel is valid.
    fn send(&mut self) -> Result<(), SendError> {
        let pixels = self.channels.convert().map_err(SendError::Frame)?;
        self.datagrams.fill(pixels);
        self.unsent = true;
        self.transmit().map_err(SendError::Transport)
    }

    fn transmit(&mut self) -> io::Result<()> {
        self.output.send_frame(&self.datagrams.packets)?;
        self.last = Some(self.clock.at(Instant::now()));
        self.unsent = false;
        Ok(())
    }

    /// Send the newest picture if that is due: at once if it has not gone out yet, or with
    /// `again`.
    fn service(&mut self, again: bool) -> io::Result<bool> {
        let repeat = || {
            self.last.is_some_and(|last| {
                again || self.clock.at(Instant::now()) - last >= due_after(SERVICE_INTERVAL)
            })
        };
        if self.output.closed || !(self.unsent || repeat()) {
            return Ok(false);
        }
        self.transmit().and(Ok(true))
    }

    fn close(&mut self, blackout: bool) {
        if blackout && !self.output.closed {
            self.datagrams.darken();
            // The light may be off already. The counters have the error.
            let _ = self.transmit();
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
pub struct TwinklyEngine {
    inner: Mutex<State<Transport>>,
    /// Channels of a frame, and of an LED.
    channels: usize,
    each: usize,
}
impl TwinklyEngine {
    fn send_input(&self, py: Python<'_>, mut input: Input, kind: u8) -> PyResult<()> {
        let result = {
            let mut state = input.lock(py, &self.inner)?;
            state.output.check_open()?;
            state.channels.snapshot(py, &input, kind, self.channels)?;
            let state = &mut *state;
            pace::work(py, state, self.channels, |state| state.send())
        };
        input.release(py);
        Ok(result?)
    }
}
#[pymethods]
impl TwinklyEngine {
    #[new]
    #[pyo3(signature=(destination, version, token, pixel_count, source_pixels, channels, mode="socket", backend="batched", batch_size=64, override_destination=None, clock=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        destination: SocketDestination,
        version: u8,
        token: Token,
        pixel_count: usize,
        source_pixels: Option<Vec<usize>>,
        channels: usize,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let receiver = destination.receiver(override_destination)?;
        let sources = source_pixels.unwrap_or_else(|| (0..pixel_count).collect());
        let datagrams = Profile::new(channels)
            .and_then(|profile| Datagrams::new(version, token, pixel_count, sources, profile))
            .map_err(PyValueError::new_err)?;
        let output = Output::open(receiver, mode, backend, batch_size)?;
        Ok(Self {
            channels: pixel_count * channels,
            each: channels,
            inner: Mutex::new(State {
                datagrams,
                channels: Channels::default(),
                output,
                clock: Clock::new(clock.map(python_clock)),
                unsent: false,
                last: None,
            }),
        })
    }
    /// Send a frame as `Input::common` takes it. False for another: nothing was done.
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let Some((input, kind)) = Input::common(frame, self.channels, Some(self.each)) else {
            return Ok(false);
        };
        self.send_input(py, input, kind).and(Ok(true))
    }
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<()> {
        let input = Input::new(frame)?;
        let kind = input.kind().unwrap_or(2);
        self.send_input(py, input, kind)
    }
    fn set_token(&self, py: Python<'_>, token: Token) -> PyResult<()> {
        let mut state = lock(py, &self.inner)?;
        state.output.check_open()?;
        state.datagrams.set_token(token);
        Ok(())
    }
    fn connect(&self, py: Python<'_>) -> PyResult<()> {
        let output = &mut lock(py, &self.inner)?.output;
        output.check_open()?;
        py.detach(|| output.transport.connect()).map_err(os_error)
    }
    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        let state = &mut *lock(py, &self.inner)?;
        pace::work(py, state, self.channels, |state| state.service(now)).map_err(os_error)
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
#[path = "../tests/twinkly.rs"]
mod tests;
