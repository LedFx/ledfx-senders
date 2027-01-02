//! Colors for a WiZ lamp over UDP: one for the whole lamp, or up to 12 runs of its segments.
//! Finding the lamp, its limits and its home's key stay outside.
//! By https://github.com/sbidy/pywizlight and its users, as the maker describes nothing.
use crate::{
    clock::{Clock, due_after, python_clock},
    destination::SocketDestination,
    encoders::{Channels, SendError, push_base64},
    input::Input,
    output::{Output, lock},
    pace::{self, Sends},
    transport::{DatagramTransport, LetGo, Transport, os_error},
};
use pyo3::{exceptions::PyValueError, prelude::*};
use ring::hmac;
use std::{
    io::{self, Write as _},
    sync::Mutex,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// The home's key, decoded from its 32 hex digits.
type Key = [u8; 16];

/// A lamp refuses a picture with more runs.
const MAX_RUNS: usize = 12;
/// The numbers from here on are the lamp's custom modes.
const FIRST_CUSTOM_SCENE: u16 = 256;
/// The fastest stream that somebody has seen a lamp follow.
const MAX_FRAMES_PER_SECOND: u8 = 30;
/// The params that switch a lamp off.
const OFF: &[u8] = b"{\"state\":false";
/// How often a picture that stays the same goes out again, as a datagram can get lost. And
/// how often `service` is to be called.
const REFRESH: Duration = Duration::from_secs(1);

/// A brightness in percent, at least `min_dimming`, and the channels that give the
/// levels back at that brightness. A dark color so keeps its tone.
fn dimmed(rgb: [u8; 3], min_dimming: u8) -> (u32, [u32; 3]) {
    let peak = u32::from(rgb[0].max(rgb[1]).max(rgb[2]));
    let dimming = (peak * 100).div_ceil(255).max(u32::from(min_dimming));
    let channels = rgb.map(|level| (u32::from(level) * 100 + dimming / 2) / dimming);
    (dimming, channels)
}

/// What the lamp's LEDs form, and how it is told a picture.
struct Layout {
    /// For a lamp with segments, how many of them each run of color covers.
    /// Empty for a lamp with one color.
    run_widths: Vec<u8>,
    scene: u16,
    min_dimming: u8,
    off_for_black: bool,
}
impl Layout {
    fn new(
        run_widths: Option<Vec<u8>>,
        scene: u16,
        min_dimming: u8,
        off_for_black: bool,
    ) -> Result<Self, &'static str> {
        if let Some(widths) = &run_widths
            && (!(1..=MAX_RUNS).contains(&widths.len()) || widths.contains(&0))
        {
            return Err("run_widths must have 1 to 12 widths of at least 1 segment");
        }
        if scene < FIRST_CUSTOM_SCENE {
            return Err("scene_id must be a custom mode, 256 or more");
        }
        if !(1..=100).contains(&min_dimming) {
            return Err("min_dimming must be 1 to 100");
        }
        Ok(Self {
            run_widths: run_widths.unwrap_or_default(),
            scene,
            min_dimming,
            off_for_black,
        })
    }
    fn pixel_count(&self) -> usize {
        self.run_widths.len().max(1)
    }
    /// The picture as the lamp's params, without the brace that ends them.
    fn write(&self, pixels: &[u8], params: &mut Vec<u8>) {
        let pixels = pixels.as_chunks::<3>().0;
        if self.run_widths.is_empty() {
            self.write_color(pixels[0], params);
        } else {
            self.write_runs(pixels, params);
        }
    }
    fn write_color(&self, rgb: [u8; 3], params: &mut Vec<u8>) {
        let (dimming, [r, g, b]) = match rgb {
            [0, 0, 0] if self.off_for_black => {
                params.extend_from_slice(OFF);
                return;
            }
            // A lamp refuses a color of zeros. This is the least light it has.
            [0, 0, 0] => (u32::from(self.min_dimming), [0, 0, 1]),
            _ => dimmed(rgb, self.min_dimming),
        };
        append(
            params,
            format_args!(
                "{{\"state\":true,\"r\":{r},\"g\":{g},\"b\":{b},\"w\":0,\"dimming\":{dimming}"
            ),
        );
    }
    fn write_runs(&self, pixels: &[[u8; 3]], params: &mut Vec<u8>) {
        append(
            params,
            format_args!(
                "{{\"state\":true,\"dimming\":100,\"sceneId\":{},\
                 \"elm\":{{\"modifier\":100,\"support\":17,\"steps\":[",
                self.scene
            ),
        );
        for (run, (rgb, width)) in pixels.iter().zip(&self.run_widths).enumerate() {
            // A run can be dark while the lamp stays on.
            let (dimming, [r, g, b]) = match rgb {
                [0, 0, 0] => (0, [0; 3]),
                _ => dimmed(*rgb, self.min_dimming),
            };
            let comma = if run == 0 { "" } else { "," };
            append(
                params,
                format_args!("{comma}[0,{r},{g},{b},0,0,0,{dimming},0,0,0,0,{width}]"),
            );
        }
        params.extend_from_slice(b"]}");
    }
}

fn append(text: &mut Vec<u8>, more: std::fmt::Arguments<'_>) {
    text.write_fmt(more).expect("a Vec takes every write");
}

/// Write the whole request. With a key, its signature covers the params exactly as
/// they stand in it: whole numbers, in this order, without a space.
fn write_request(request: &mut Vec<u8>, params: &[u8], key: Option<&hmac::Key>, unix_time: u64) {
    request.clear();
    request.extend_from_slice(b"{\"method\":\"setPilot\",");
    if key.is_some() {
        request.extend_from_slice(b"\"env\":\"pro\",");
    }
    request.extend_from_slice(b"\"params\":");
    let signed_from = request.len();
    request.extend_from_slice(params);
    if let Some(key) = key {
        append(request, format_args!(",\"sigTs\":{unix_time}}}"));
        let signature = hmac::sign(key, &request[signed_from..]);
        request.extend_from_slice(b",\"hmac\":\"");
        push_base64(request, signature.as_ref());
        request.extend_from_slice(b"\"}");
    } else {
        request.extend_from_slice(b"}}");
    }
}

/// The number of the error in a lamp's answer, or None if it took the picture.
fn refusal(answer: &[u8]) -> Option<i32> {
    let (_, error) = std::str::from_utf8(answer).ok()?.split_once("\"error\"")?;
    let (_, code) = error.split_once("\"code\":")?;
    let code = code.trim_start();
    let end = code
        .find(|digit: char| digit != '-' && !digit.is_ascii_digit())
        .unwrap_or(code.len());
    code[..end].parse().ok()
}

/// When the next picture may go out.
struct Pace {
    interval: Duration,
    /// The last one went out at the first, and the next may from the second on.
    sent_and_due: Option<(Instant, Instant)>,
}
impl Pace {
    /// The picture that the lamp was told last goes out again after `refresh`.
    fn allows(&self, now: Instant, is_unchanged: bool, refresh: Duration) -> bool {
        self.sent_and_due.is_none_or(|(sent, due)| {
            if is_unchanged {
                now.duration_since(sent) >= refresh
            } else {
                now >= due
            }
        })
    }
    /// A caller that comes a little late doesn't move the whole beat, or 30 frames a
    /// second would become 15 at a pace of 20.
    fn sent(&mut self, now: Instant) {
        let due = match self.sent_and_due {
            Some((_, due)) if now < due + self.interval => due,
            _ => now,
        };
        self.sent_and_due = Some((now, due + self.interval));
    }
}

struct State<T: DatagramTransport> {
    layout: Layout,
    key: Option<hmac::Key>,
    pace: Pace,
    /// The params of the picture that went out last, and of the next one.
    sent: Vec<u8>,
    next: Vec<u8>,
    /// Whether `next` is a frame that did not go out.
    waiting: bool,
    /// Whether the picture has to go out at the next beat, also if the lamp was told it.
    again: bool,
    request: Vec<u8>,
    refusal: Option<i32>,
    channels: Channels,
    output: Output<T>,
    clock: Clock,
}
impl<T: DatagramTransport> State<T> {
    /// Send the snapshot in `channels`. Returns false, and sends nothing, if it is
    /// too soon or the lamp was just told the same.
    fn send(&mut self, now: Instant, unix_time: u64) -> Result<bool, SendError> {
        let pixels = self.channels.convert().map_err(SendError::Frame)?;
        self.next.clear();
        self.layout.write(pixels, &mut self.next);
        self.waiting = true;
        self.send_next(now, unix_time, REFRESH)
            .map_err(SendError::Transport)
    }

    /// Send the newest frame, if it did not go out yet, or else the last one again. False
    /// if neither is due. With `again` it is due as soon as the pace allows it, for this
    /// call or a later one.
    fn service(&mut self, now: Instant, unix_time: u64, again: bool) -> io::Result<bool> {
        if self.output.closed || !self.waiting && self.sent.is_empty() {
            return Ok(false);
        }
        self.again |= again;
        if !self.waiting {
            self.next.clone_from(&self.sent);
        }
        self.send_next(now, unix_time, due_after(REFRESH))
    }

    /// A lamp has no black, so it is switched off. That doesn't wait for the pace.
    fn close(&mut self, blackout: bool, unix_time: u64) {
        if blackout && !self.output.closed {
            self.next.clear();
            self.next.extend_from_slice(OFF);
            // The lamp may be off already. The counters have the error.
            let _ = self.transmit(unix_time);
        }
        self.output.close();
    }

    fn send_next(&mut self, now: Instant, unix_time: u64, refresh: Duration) -> io::Result<bool> {
        let outcome = self.send_if_due(now, unix_time, refresh);
        if outcome.is_err() {
            // The lamp is gone. Once it is back it needs the picture at once.
            self.pace.sent_and_due = None;
        }
        outcome
    }
    fn send_if_due(&mut self, now: Instant, unix_time: u64, refresh: Duration) -> io::Result<bool> {
        self.output
            .transport
            .receive(&mut |answer| self.refusal = refusal(answer))?;
        if !self
            .pace
            .allows(now, !self.again && self.next == self.sent, refresh)
        {
            return Ok(false);
        }
        self.transmit(unix_time)?;
        self.pace.sent(now);
        std::mem::swap(&mut self.sent, &mut self.next);
        self.waiting = false;
        self.again = false;
        Ok(true)
    }
    fn transmit(&mut self, unix_time: u64) -> io::Result<()> {
        write_request(&mut self.request, &self.next, self.key.as_ref(), unix_time);
        self.output.send_frame(std::slice::from_ref(&self.request))
    }
}

/// For the signature, which a lamp compares with its own clock.
fn unix_time() -> u64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |since| since.as_secs())
}

impl Sends for State<Transport> {
    fn keep_gil(&mut self, let_go: Option<LetGo>) {
        self.output.transport.keep_gil(let_go);
    }
}

#[pyclass]
pub struct WizEngine {
    inner: Mutex<State<Transport>>,
    channels: usize,
}
impl WizEngine {
    fn send_input(&self, py: Python<'_>, mut input: Input, kind: u8) -> PyResult<bool> {
        let result = {
            let mut state = input.lock(py, &self.inner)?;
            state.output.check_open()?;
            state.channels.snapshot(py, &input, kind, self.channels)?;
            let state = &mut *state;
            pace::work(py, state, self.channels, |state| {
                state.send(state.clock.at(Instant::now()), unix_time())
            })
        };
        input.release(py);
        Ok(result?)
    }
}
#[pymethods]
impl WizEngine {
    #[new]
    #[pyo3(signature=(destination, run_widths, scene, min_dimming, off_for_black, key, frames_per_second, mode="socket", backend="batched", batch_size=64, override_destination=None, clock=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        destination: SocketDestination,
        run_widths: Option<Vec<u8>>,
        scene: u16,
        min_dimming: u8,
        off_for_black: bool,
        key: Option<Key>,
        frames_per_second: u8,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let receiver = destination.receiver(override_destination)?;
        let layout = Layout::new(run_widths, scene, min_dimming, off_for_black)
            .map_err(PyValueError::new_err)?;
        if !(1..=MAX_FRAMES_PER_SECOND).contains(&frames_per_second) {
            return Err(PyValueError::new_err("frames_per_second must be 1 to 30"));
        }
        let output = Output::open(receiver, mode, backend, batch_size)?;
        Ok(Self {
            channels: layout.pixel_count() * 3,
            inner: Mutex::new(State {
                layout,
                key: key.map(|key| hmac::Key::new(hmac::HMAC_SHA256, &key)),
                pace: Pace {
                    interval: Duration::from_secs(1) / u32::from(frames_per_second),
                    sent_and_due: None,
                },
                sent: Vec::new(),
                next: Vec::new(),
                waiting: false,
                again: false,
                request: Vec::new(),
                refusal: None,
                channels: Channels::default(),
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
            state.service(state.clock.at(Instant::now()), unix_time(), now)
        })
        .map_err(os_error)
    }
    fn close(&self, py: Python<'_>, blackout: bool) -> PyResult<()> {
        let state = &mut *lock(py, &self.inner)?;
        py.detach(|| state.close(blackout, unix_time()));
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
    #[getter]
    fn refusal(&self, py: Python<'_>) -> PyResult<Option<i32>> {
        Ok(lock(py, &self.inner)?.refusal)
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
#[path = "../tests/wiz.rs"]
mod tests;

#[cfg(fuzzing)]
#[path = "../fuzz/python/wiz.rs"]
pub mod fuzz;
