//! Whole-frame DDP/OPC engine sharing owned banks and deadline UDP transport.
//! DDP is after the description of 3waylabs, as updated on 5 September 2022.
use crate::buffer::{Banks, Levels};
use crate::clock::{Clock, due_after, python_clock};
use crate::color::{Color, White};
use crate::destination::SocketDestination;
use crate::input::Input;
use crate::output::{Output, lock};
use crate::pace::{self, Sends};
use crate::transport::{DatagramTransport, LetGo, Transport, TransportInfo, send_error};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::{
    io,
    sync::Mutex,
    time::{Duration, Instant},
};

/// The data types of the DDP specification: bits 3-5 name the colors, and 3 in the
/// lower bits is eight bits for each channel.
const RGB: u8 = 0b00_001_011;
const RGBW: u8 = 0b00_011_011;

fn banks(count: usize, id: u8, color: Color) -> Result<Banks, &'static str> {
    let sent = color.sent_count(count)?;
    if sent == 0 || sent > u32::MAX as usize || id == 0 {
        return Err("invalid DDP channel count or destination ID");
    }
    let data_type = if color.white == White::None {
        RGB
    } else {
        RGBW
    };
    let mut templates = Vec::new();
    let mut spans = Vec::new();
    // 1440 bytes are whole LEDs, with three channels and with four.
    for start in (0..sent).step_by(1440) {
        let len = (sent - start).min(1440);
        let mut p = vec![0; 10 + len];
        p[0] = if start + len == sent { 0x41 } else { 0x40 };
        p[2] = data_type;
        p[3] = id;
        p[4..8].copy_from_slice(&(start as u32).to_be_bytes());
        p[8..10].copy_from_slice(&(len as u16).to_be_bytes());
        spans.push((templates.len(), start, 0, len));
        templates.push(p);
    }
    let levels = Levels::new(count, color)?;
    Banks::with_levels(templates, spans, levels, 10)
}

struct State<T: DatagramTransport> {
    banks: Banks,
    output: Output<T>,
    ddp: bool,
    sequence: u8,
    clock: Clock,
    /// Whether staging has a picture that has not gone out.
    unsent: bool,
    /// Whether one ever went out, which is then in `committed`.
    shown: bool,
    /// When that was.
    last: Option<Instant>,
    /// After how long without one `service` repeats it, if ever.
    service_interval: Option<Duration>,
}
impl<T: DatagramTransport> State<T> {
    fn send(&mut self, kind: u8) -> io::Result<()> {
        self.banks
            .prepare(kind)
            .map_err(|e| io::Error::new(io::ErrorKind::InvalidInput, e))?;
        self.unsent = true;
        self.transmit()
    }

    /// Send the newest picture, also if it went out already.
    fn transmit(&mut self) -> io::Result<()> {
        let packets = if self.unsent {
            &mut self.banks.staging
        } else {
            &mut self.banks.committed
        };
        if self.ddp {
            self.sequence = self.sequence % 15 + 1;
            for packet in packets.iter_mut() {
                packet[1] = self.sequence;
            }
        }
        self.output.send_frame(packets)?;
        // Without a service nobody asks for it.
        self.last = self.service_interval.map(|_| self.clock.at(Instant::now()));
        if self.unsent {
            self.banks.commit();
            self.unsent = false;
            self.shown = true;
        }
        Ok(())
    }

    /// Send the newest picture if that is due: at once if it has not gone out yet, or with
    /// `again`.
    fn service(&mut self, again: bool) -> io::Result<bool> {
        let repeat = match (self.last, self.service_interval) {
            _ if again => self.shown,
            (Some(last), Some(interval)) => {
                self.clock.at(Instant::now()) - last >= due_after(interval)
            }
            _ => false,
        };
        if self.output.closed || !(self.unsent || repeat) {
            return Ok(false);
        }
        self.transmit().and(Ok(true))
    }

    fn close(&mut self, blackout: bool) {
        if blackout && !self.output.closed {
            self.banks.darken();
            self.unsent = true;
            // The light may be off already. Its counters have the error.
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
pub struct PacketEngine {
    inner: Mutex<State<Transport>>,
    /// Values in a frame, and in a row of an array: DDP takes any shape.
    channels: usize,
    each: Option<usize>,
}
impl PacketEngine {
    fn send_input(&self, py: Python<'_>, mut input: Input) -> PyResult<()> {
        let result = {
            let mut s = input.lock(py, &self.inner)?;
            s.output.check_open()?;
            let kind = s.banks.snapshot_input(py, &input)?;
            let s = &mut *s;
            pace::work(py, s, self.channels, |s| s.send(kind))
        };
        input.release(py);
        result.map_err(send_error)
    }
}
#[pymethods]
impl PacketEngine {
    fn _test_hold_lock(
        &self,
        py: Python<'_>,
        gate: &crate::test_gate::TestLockGate,
    ) -> PyResult<()> {
        gate.hold_lock(py, &self.inner)
    }

    #[new]
    #[pyo3(signature=(protocol,pixels,destination,identifier,color_order="RGB",white_mode=None,service_interval=None,mode="socket",backend="batched",batch_size=64,override_destination=None,clock=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        protocol: &str,
        pixels: usize,
        destination: SocketDestination,
        identifier: u8,
        color_order: &str,
        white_mode: Option<&str>,
        service_interval: Option<f64>,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let color = Color::new(color_order, white_mode).map_err(PyValueError::new_err)?;
        let channels = pixels.saturating_mul(color.given_channels());
        let (banks, each) = match protocol {
            "ddp" => (banks(channels, identifier, color), None),
            "opc" => (crate::opc::banks(pixels, identifier), Some(3)),
            _ => return Err(PyValueError::new_err("invalid protocol")),
        };
        let service_interval = service_interval
            .map(Duration::try_from_secs_f64)
            .transpose()
            .map_err(|_| PyValueError::new_err("invalid service interval"))?;
        let banks = banks.map_err(PyValueError::new_err)?;
        let receiver = destination.receiver(override_destination)?;
        let output = Output::open(receiver, mode, backend, batch_size)?;
        Ok(Self {
            inner: Mutex::new(State {
                banks,
                output,
                ddp: protocol == "ddp",
                sequence: 1,
                clock: Clock::new(clock.map(python_clock)),
                unsent: false,
                shown: false,
                last: None,
                service_interval,
            }),
            channels,
            each,
        })
    }
    /// Send a frame as `Input::common` takes it. False for another: nothing was done.
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let Some((input, _)) = Input::common(frame, self.channels, self.each) else {
            return Ok(false);
        };
        self.send_input(py, input).and(Ok(true))
    }
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<()> {
        self.send_input(py, Input::new(frame)?)
    }
    fn connect(&self, py: Python<'_>) -> PyResult<()> {
        let output = &mut lock(py, &self.inner)?.output;
        output.check_open()?;
        py.detach(|| output.transport.connect()).map_err(send_error)
    }
    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        let s = &mut *lock(py, &self.inner)?;
        pace::work(py, s, self.channels, |s| s.service(now)).map_err(send_error)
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
        Ok(lock(py, &self.inner)?.banks.committed.clone())
    }
}

#[cfg(test)]
#[path = "../tests/ddp.rs"]
mod tests;
