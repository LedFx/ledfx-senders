//! Stateful OSC and WLED realtime submission over the shared deadline transport.
//! The realtime packets are after the documentation and the code of WLED 16.1.0.
use crate::{
    clock::{Clock, due_after, python_clock},
    color::{Color, White},
    destination::SocketDestination,
    input::Input,
    original::Original,
    osc,
    output::{Output, lock},
    pace::{self, Sends},
    transport::{DatagramTransport, LetGo, Transport, TransportInfo, send_error},
};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::{
    io,
    sync::Mutex,
    time::{Duration, Instant},
};

/// WLED on an ESP32 reads at most this much of a realtime datagram and drops the rest.
const WLED_READS: usize = 1460;
const DRGB_PIXELS: usize = (WLED_READS - 2) / 3;
const DRGBW_PIXELS: usize = (WLED_READS - 2) / 4;
const DNRGB_PIXELS: usize = (WLED_READS - 4) / 3;
const HYPERHDR_PIXELS: usize = 1500 / 3;

enum Layout {
    Osc(osc::Layout),
    Realtime {
        kind: u8,
        adaptive: bool,
        timeout: u8,
        /// What the packets have room for: white LEDs only in DRGBW.
        color: Color,
        colored: Vec<u8>,
        packets: Vec<Vec<u8>>,
    },
}
impl Layout {
    fn realtime(
        pixels: usize,
        mode: &str,
        timeout: u8,
        color: Color,
    ) -> Result<Self, &'static str> {
        if pixels > 65536 || timeout == 0 {
            return Err("invalid realtime pixel count or timeout");
        }
        let kind = match mode {
            "DRGB" if pixels <= DRGB_PIXELS => 2,
            "WARLS" if pixels <= 255 => 1,
            "DRGBW" if pixels <= DRGBW_PIXELS => 3,
            "DNRGB" => 4,
            "adaptive_smallest" if pixels <= 255 => 2,
            "RGB (HyperHDR)" if pixels <= HYPERHDR_PIXELS => 0,
            // HyperHDR drops a longer datagram, and everything that isn't plain RGB.
            "RGB (HyperHDR)" => return Err("RGB (HyperHDR) takes at most 500 LEDs"),
            "DRGB" | "WARLS" | "DRGBW" | "adaptive_smallest" => {
                if pixels <= DRGB_PIXELS {
                    2
                } else {
                    4
                }
            }
            _ => return Err("invalid realtime packet type"),
        };
        if kind != 3 && color.white == White::Given {
            return Err("white_mode \"given\" needs DRGBW, for at most 364 LEDs");
        }
        // A packet without white leaves it in the colors, also with White::Accurate.
        let white = match (kind, color.white) {
            (3, White::None) => White::Zero,
            (3, white) => white,
            _ => White::None,
        };
        let color = Color { white, ..color };
        let packets = if kind == 4 {
            (0..pixels)
                .step_by(DNRGB_PIXELS)
                .map(|start| vec![0; 4 + (pixels - start).min(DNRGB_PIXELS) * 3])
                .collect()
        } else {
            vec![Vec::with_capacity(2 + pixels * 4)]
        };
        Ok(Self::Realtime {
            kind,
            adaptive: mode == "adaptive_smallest" && pixels <= 255,
            timeout,
            color,
            colored: vec![0; pixels * color.channels()],
            packets,
        })
    }
    /// Whether a packet can have only the LEDs that changed.
    fn sends_changes(&self) -> bool {
        matches!(
            self,
            Self::Realtime { kind: 1, .. } | Self::Realtime { adaptive: true, .. }
        )
    }
    fn packets(&self) -> &[Vec<u8>] {
        match self {
            Self::Osc(l) => &l.packets,
            Self::Realtime { packets, .. } => packets,
        }
    }
    fn packets_mut(&mut self) -> &mut Vec<Vec<u8>> {
        match self {
            Self::Osc(l) => &mut l.packets,
            Self::Realtime { packets, .. } => packets,
        }
    }
    /// Fill the packets. True when they carry every LED, also those that didn't change.
    fn pack(&mut self, bytes: &[u8], mask: &[bool], changed: usize) -> bool {
        match self {
            Self::Osc(l) => {
                l.pack(bytes);
                true
            }
            Self::Realtime {
                kind,
                adaptive,
                timeout,
                color,
                colored,
                packets,
            } => {
                let bytes = if *color == Color::RGB {
                    bytes
                } else {
                    color.apply(bytes, colored);
                    colored
                };
                let kind = if *adaptive {
                    if changed * 4 < mask.len() * 3 { 1 } else { 2 }
                } else {
                    *kind
                };
                if kind == 4 {
                    for (index, (packet, payload)) in packets
                        .iter_mut()
                        .zip(bytes.chunks(DNRGB_PIXELS * 3))
                        .enumerate()
                    {
                        packet[0] = 4;
                        packet[1] = *timeout;
                        packet[2..4]
                            .copy_from_slice(&((index * DNRGB_PIXELS) as u16).to_be_bytes());
                        packet[4..].copy_from_slice(payload);
                    }
                } else {
                    let packet = &mut packets[0];
                    packet.clear();
                    if kind != 0 {
                        packet.extend_from_slice(&[kind, *timeout])
                    }
                    match kind {
                        0 | 2 | 3 => packet.extend_from_slice(bytes),
                        1 => {
                            for (i, (rgb, &changed)) in
                                bytes.as_chunks::<3>().0.iter().zip(mask).enumerate()
                            {
                                if changed {
                                    packet.push(i as u8);
                                    packet.extend_from_slice(rgb)
                                }
                            }
                        }
                        _ => unreachable!(),
                    }
                }
                kind != 1 || changed == mask.len()
            }
        }
    }
}
struct State<T: DatagramTransport> {
    current: Original,
    previous: Original,
    /// Whether there was a frame: `previous` has the newest valid one.
    given: bool,
    /// Whether that went out.
    sent: bool,
    bytes: Vec<u8>,
    mask: Vec<bool>,
    layout: Layout,
    committed: Vec<Vec<u8>>,
    output: Output<T>,
    minimise: bool,
    clock: Clock,
    /// After how long an unchanged frame is sent again, and a frame carries every LED,
    /// if ever.
    interval: Option<Duration>,
    /// When a frame was last sent.
    last: Option<Instant>,
    /// When a frame with every LED was last sent.
    last_whole: Option<Instant>,
    attempts: u64,
    suppressed: u64,
    frames: u64,
}
impl<T: DatagramTransport> State<T> {
    fn now(&self) -> Instant {
        self.clock.at(Instant::now())
    }

    fn interval_over(&self, since: Option<Instant>, now: Instant) -> bool {
        since.is_none_or(|t| self.interval.is_some_and(|interval| now - t >= interval))
    }

    /// Mark the LEDs that changed, and count them. Only packets that can have just these
    /// need the marks: for all others one change is as good as all.
    fn changed(&mut self) -> usize {
        if self.layout.sends_changes() {
            self.current
                .changed(&self.previous, self.sent, &mut self.mask)
        } else if self.sent && self.current.equals(&self.previous) {
            0
        } else {
            self.mask.len()
        }
    }

    /// False when the frame was suppressed as unchanged.
    fn send(&mut self, now: Instant) -> io::Result<bool> {
        let suppress = self.minimise && !self.interval_over(self.last, now);
        let whole_due = self.interval_over(self.last_whole, now);
        // Before the conversion, which an unchanged frame doesn't need: it has no NaN, as
        // it equals one that went out.
        let changed = if suppress || (!whole_due && self.layout.sends_changes()) {
            self.changed()
        } else {
            self.mask.len()
        };
        if changed == 0 && suppress {
            self.attempts += 1;
            self.suppressed += 1;
            return Ok(false);
        }
        self.current
            .encode(&mut self.bytes)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        self.attempts += 1;
        std::mem::swap(&mut self.current, &mut self.previous);
        self.given = true;
        if whole_due {
            // With only its changes, a light that lost a packet or restarted would stay
            // wrong. Without any LED, WLED only renews its realtime lock.
            self.transmit_whole(now)?;
        } else {
            self.transmit(changed, now)?;
        }
        Ok(true)
    }

    /// Send the newest picture if that is due: at once if it has not gone out yet, or with
    /// `again`.
    fn service(&mut self, now: Instant, again: bool) -> io::Result<bool> {
        let over = |interval| self.last.is_none_or(|t| now - t >= due_after(interval));
        let due = again || !self.sent || self.interval.is_some_and(over);
        if !self.given || self.output.closed || !due {
            return Ok(false);
        }
        self.previous
            .encode(&mut self.bytes)
            .expect("send() refuses a frame with NaN");
        self.transmit_whole(now).and(Ok(true))
    }

    fn close(&mut self, blackout: bool) {
        if blackout && !self.output.closed {
            self.bytes.fill(0);
            // The light may be off already. Its counters have the error.
            let _ = self.transmit_whole(self.now());
        }
        self.output.close();
    }

    fn transmit_whole(&mut self, now: Instant) -> io::Result<()> {
        self.mask.fill(true);
        self.transmit(self.mask.len(), now)
    }

    /// Send the bytes, of which so many LEDs are marked as changed.
    fn transmit(&mut self, changed: usize, now: Instant) -> io::Result<()> {
        let whole = self.layout.pack(&self.bytes, &self.mask, changed);
        // After an error the light has an unknown part of it, so the next has every LED.
        self.sent = false;
        self.output.send_frame(self.layout.packets())?;
        self.sent = true;
        // pack() writes all that changes, whatever the packets had before.
        std::mem::swap(&mut self.committed, self.layout.packets_mut());
        self.last = Some(now);
        if whole {
            self.last_whole = Some(now);
        }
        self.frames += 1;
        Ok(())
    }
}
impl Sends for State<Transport> {
    fn keep_gil(&mut self, let_go: Option<LetGo>) {
        self.output.transport.keep_gil(let_go);
    }
}

#[pyclass]
pub struct StatefulEngine {
    inner: Mutex<State<Transport>>,
    /// Values in a frame, and for each LED.
    count: usize,
    each: usize,
}
impl StatefulEngine {
    fn send_input(&self, py: Python<'_>, mut input: Input, kind: u8) -> PyResult<bool> {
        let result = {
            let mut state = input.lock(py, &self.inner)?;
            state.output.check_open()?;
            state.current.snapshot(py, &input, kind, self.count)?;
            let state = &mut *state;
            pace::work(py, state, self.count, |state| state.send(state.now()))
        };
        input.release(py);
        result.map_err(send_error)
    }
}
#[pymethods]
impl StatefulEngine {
    #[new]
    #[pyo3(signature=(protocol,pixels,destination,mode_name,paths,timeout,minimise,interval,mode="socket",backend="batched",batch_size=64,override_destination=None,color_order="RGB",white_mode=None,clock=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        protocol: &str,
        pixels: usize,
        destination: SocketDestination,
        mode_name: &str,
        paths: Vec<Vec<u8>>,
        timeout: u8,
        minimise: bool,
        interval: Option<f64>,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
        color_order: &str,
        white_mode: Option<&str>,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        if pixels == 0 || pixels > 1_000_000 {
            return Err(PyValueError::new_err("invalid pixel count"));
        }
        let interval = interval
            .map(Duration::try_from_secs_f64)
            .transpose()
            .map_err(|_| PyValueError::new_err("keepalive_interval must be 0 or more seconds"))?;
        let color = Color::new(color_order, white_mode).map_err(PyValueError::new_err)?;
        let each = color.given_channels();
        let count = pixels * each;
        let layout = match protocol {
            "osc" => osc::Layout::new(count, mode_name, paths).map(Layout::Osc),
            "realtime" => Layout::realtime(pixels, mode_name, timeout, color),
            _ => Err("invalid protocol"),
        }
        .map_err(PyValueError::new_err)?;
        let receiver = destination.receiver(override_destination)?;
        let output = Output::open(receiver, mode, backend, batch_size)?;
        Ok(Self {
            count,
            each,
            inner: Mutex::new(State {
                current: Original::default(),
                previous: Original::default(),
                given: false,
                sent: false,
                bytes: vec![0; count],
                mask: vec![false; pixels],
                committed: layout.packets().to_vec(),
                layout,
                output,
                minimise,
                clock: Clock::new(clock.map(python_clock)),
                interval,
                last: None,
                last_whole: None,
                attempts: 0,
                suppressed: 0,
                frames: 0,
            }),
        })
    }
    /// Send a frame as `Input::common` takes it. None for another: nothing was done.
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<Option<bool>> {
        let Some((input, kind)) = Input::common(frame, self.count, Some(self.each)) else {
            return Ok(None);
        };
        self.send_input(py, input, kind).map(Some)
    }
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let input = Input::new(frame)?;
        let kind = input
            .kind()
            .ok_or_else(|| PyValueError::new_err("unsupported channel dtype"))?;
        self.send_input(py, input, kind)
    }
    fn connect(&self, py: Python<'_>) -> PyResult<()> {
        let output = &mut lock(py, &self.inner)?.output;
        output.check_open()?;
        py.detach(|| output.transport.connect()).map_err(send_error)
    }
    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        let s = &mut *lock(py, &self.inner)?;
        pace::work(py, s, self.count, |s| s.service(s.now(), now)).map_err(send_error)
    }
    fn frame_counters(&self, py: Python<'_>) -> PyResult<(u64, u64, u64)> {
        let s = lock(py, &self.inner)?;
        Ok((s.attempts, s.suppressed, s.frames))
    }
    fn _test_hold_lock(
        &self,
        py: Python<'_>,
        gate: &crate::test_gate::TestLockGate,
    ) -> PyResult<()> {
        gate.hold_lock(py, &self.inner)
    }

    fn close(&self, py: Python<'_>, blackout: bool) -> PyResult<()> {
        let s = &mut *lock(py, &self.inner)?;
        py.detach(|| s.close(blackout));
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
    fn counters(&self, py: Python<'_>) -> PyResult<(u64, u64, u64)> {
        Ok(lock(py, &self.inner)?.output.counters.all())
    }
    fn captures(&self, py: Python<'_>) -> PyResult<Vec<(Vec<u8>, String)>> {
        Ok(lock(py, &self.inner)?.output.transport.captures())
    }
    fn transport_info(&self, py: Python<'_>) -> PyResult<TransportInfo> {
        Ok(lock(py, &self.inner)?.output.transport.info())
    }
    fn committed_copy(&self, py: Python<'_>) -> PyResult<Vec<Vec<u8>>> {
        Ok(lock(py, &self.inner)?.committed.clone())
    }
}

#[cfg(test)]
#[path = "../tests/realtime.rs"]
mod tests;
