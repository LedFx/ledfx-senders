//! Nanoleaf's single-datagram UDP output. REST/HTTP session control stays outside.
//! By the maker's Open API documentation, version 8: docs/protocols/nanoleaf.md has the link.
use crate::{
    buffer::Banks,
    destination::SocketDestination,
    input::Input,
    output::{Output, lock},
    pace::{self, Sends},
    transport::{DatagramTransport, LetGo, Transport, TransportInfo, os_error, send_error},
};
use pyo3::{exceptions::PyValueError, prelude::*};
use std::{io, sync::Mutex};

/// The panel layouts the sender accepts: 1..=255 u8 IDs for version 1,
/// 1..=8188 u16 IDs for version 2, every ID unique.
pub(crate) fn check_layout(version: u8, ids: &[u16]) -> Result<(), &'static str> {
    let limit = match version {
        1 => 255,
        2 => 8188,
        _ => return Err("invalid Nanoleaf version"),
    };
    if ids.is_empty()
        || ids.len() > limit
        || (version == 1 && ids.iter().any(|id| *id > 255))
        || ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id))
    {
        return Err("invalid Nanoleaf panel layout");
    }
    Ok(())
}

fn banks(version: u8, ids: &[u16]) -> Result<Banks, &'static str> {
    check_layout(version, ids)?;
    let mut packet = if version == 1 {
        vec![ids.len() as u8]
    } else {
        (ids.len() as u16).to_be_bytes().to_vec()
    };
    let mut spans = Vec::with_capacity(ids.len());
    for (i, id) in ids.iter().enumerate() {
        let rgb = packet.len() + 2;
        if version == 1 {
            packet.extend_from_slice(&[*id as u8, 1, 0, 0, 0, 0, 1]);
        } else {
            packet.extend_from_slice(&id.to_be_bytes());
            packet.extend_from_slice(&[0, 0, 0, 0, 0, 0]);
        }
        spans.push((0, i * 3, rgb, 3));
    }
    Banks::new(vec![packet], spans, ids.len() * 3, 0)
}

struct State<T: DatagramTransport> {
    banks: Banks,
    /// Whether staging has a picture that has not gone out.
    unsent: bool,
    /// Whether one ever went out, which is then in `committed`.
    shown: bool,
    output: Output<T>,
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
        if self.unsent {
            self.output.send_frame(&self.banks.staging)?;
            self.banks.commit();
            self.unsent = false;
            self.shown = true;
            Ok(())
        } else {
            self.output.send_frame(&self.banks.committed)
        }
    }

    /// Send the newest picture if it has not gone out, or with `again`. The panels keep one
    /// without being told again.
    fn service(&mut self, again: bool) -> io::Result<bool> {
        if !(self.unsent || again && self.shown) || self.output.closed {
            return Ok(false);
        }
        self.transmit().and(Ok(true))
    }

    fn close(&mut self, blackout: bool) {
        if blackout && !self.output.closed {
            self.banks.darken();
            // The panels may be off already. The counters have the error.
            let _ = self.output.send_frame(&self.banks.staging);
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
pub struct NanoleafEngine {
    inner: Mutex<State<Transport>>,
    channels: usize,
}
impl NanoleafEngine {
    fn send_input(&self, py: Python<'_>, mut input: Input) -> PyResult<()> {
        let result = {
            let mut state = input.lock(py, &self.inner)?;
            state.output.check_open()?;
            let kind = state.banks.snapshot_input(py, &input)?;
            let state = &mut *state;
            pace::work(py, state, self.channels, |state| state.send(kind))
        };
        input.release(py);
        result.map_err(send_error)
    }
}
#[pymethods]
impl NanoleafEngine {
    #[new]
    #[pyo3(signature=(destination, version, ids, mode="socket", backend="batched", batch_size=64, override_destination=None))]
    fn new(
        destination: SocketDestination,
        version: u8,
        ids: Vec<u16>,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
    ) -> PyResult<Self> {
        let banks = banks(version, &ids).map_err(PyValueError::new_err)?;
        let receiver = destination.receiver(override_destination)?;
        let output = Output::open(receiver, mode, backend, batch_size)?;
        Ok(Self {
            inner: Mutex::new(State {
                banks,
                unsent: false,
                shown: false,
                output,
            }),
            channels: ids.len() * 3,
        })
    }
    /// Send a frame as `Input::common` takes it. False for another: nothing was done.
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let Some((input, _)) = Input::common(frame, self.channels, Some(3)) else {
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
        py.detach(|| output.transport.connect()).map_err(os_error)
    }
    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        let state = &mut *lock(py, &self.inner)?;
        pace::work(py, state, self.channels, |state| state.service(now)).map_err(send_error)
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
    fn counters(&self, py: Python<'_>) -> PyResult<(u64, u64, u64)> {
        Ok(lock(py, &self.inner)?.output.counters.all())
    }
    fn transport_info(&self, py: Python<'_>) -> PyResult<TransportInfo> {
        Ok(lock(py, &self.inner)?.output.transport.info())
    }
    fn captures(&self, py: Python<'_>) -> PyResult<Vec<(Vec<u8>, String)>> {
        Ok(lock(py, &self.inner)?.output.transport.captures())
    }
    fn committed_copy(&self, py: Python<'_>) -> PyResult<Vec<Vec<u8>>> {
        Ok(lock(py, &self.inner)?.banks.committed.clone())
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
mod tests {
    use super::*;
    use crate::{
        output::Counters,
        transport::{Datagram, Deadline},
    };
    use std::time::{Duration, Instant};
    struct Refuse;
    impl DatagramTransport for Refuse {
        fn send_batch(&mut self, _: &[Datagram<'_>], deadline: &mut Deadline) -> io::Result<usize> {
            let left = deadline
                .end(Instant::now)
                .saturating_duration_since(Instant::now());
            assert!(left <= Duration::from_millis(200) && left > Duration::ZERO);
            Ok(0)
        }
        fn close(&mut self) {}
    }
    #[test]
    fn rejected_datagram_does_not_commit_or_count_acceptance() {
        let mut state = State {
            unsent: false,
            shown: false,
            banks: banks(1, &[7]).unwrap(),
            output: Output::new(Refuse, "127.0.0.1:60222".parse().unwrap()),
        };
        let committed = state.banks.committed.clone();
        assert_eq!(state.send(0).unwrap_err().kind(), io::ErrorKind::TimedOut);
        let counters = Counters {
            errors: 1,
            ..Counters::default()
        };
        assert_eq!(state.output.counters, counters);
        assert_eq!(state.banks.committed, committed);
    }
}
