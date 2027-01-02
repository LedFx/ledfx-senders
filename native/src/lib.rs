//! Native packet engine for the independent led-protocols distribution.
pub mod artnet;
mod awa;
pub mod buffer;
mod change_mask;
mod check_bytes;
mod clock;
pub mod color;
mod convert;
pub mod ddp;
mod deadline;
mod destination;
mod dmx_usb_pro;
mod encoders;
mod hue;
mod input;
mod lifx;
mod nanoleaf;
pub mod opc;
mod original;
mod osc;
pub mod output;
mod pace;
mod realtime;
mod refused;
pub mod sender;
mod test_gate;
pub mod transport;
mod twinkly;
pub mod universes;
mod wiz;
mod yeelight;
use crate::buffer::Levels;
use crate::clock::{Clock, python_clock};
use crate::color::Color;
use crate::destination::SocketDestination;
use crate::input::Input;
use crate::output::lock;
use crate::pace::Sends;
use crate::sender::Sender;
use crate::transport::{
    DatagramTransport, Destinations, LetGo, Transport, TransportInfo, os_error, send_error,
};
use crate::universes::{Bank, Placement};
use pyo3::types::PyDict;
use std::net::SocketAddrV4;

#[pyfunction]
fn engine_info(py: Python<'_>) -> PyResult<Bound<'_, PyDict>> {
    let info = PyDict::new(py);
    info.set_item("engine", "ledfx-e131")?;
    info.set_item("version", env!("CARGO_PKG_VERSION"))?;
    info.set_item("compiler", env!("LEDFX_RUSTC_VERSION"))?;
    info.set_item("profile", env!("LEDFX_BUILD_PROFILE"))?;
    Ok(info)
}

// Every mutable bank, sequence and transport is behind the per-engine mutex.
// Exporter callbacks occur outside it; lock_py_attached cooperates with GC.
#[pymodule(gil_used = false)]
fn _native(module: &Bound<'_, PyModule>) -> PyResult<()> {
    module.add_class::<Engine>()?;
    module.add_class::<EnginePart>()?;
    module.add_class::<ddp::PacketEngine>()?;
    module.add_class::<artnet::ArtNetEngine>()?;
    module.add_class::<artnet::ArtNetEnginePart>()?;
    module.add_class::<realtime::StatefulEngine>()?;
    module.add_class::<test_gate::TestLockGate>()?;
    module.add_class::<nanoleaf::NanoleafEngine>()?;
    module.add_class::<twinkly::TwinklyEngine>()?;
    module.add_class::<wiz::WizEngine>()?;
    module.add_class::<lifx::LifxEngine>()?;
    module.add_class::<dmx_usb_pro::DmxUsbProEngine>()?;
    module.add_class::<dmx_usb_pro::DmxUsbProEnginePart>()?;
    module.add_class::<yeelight::YeelightEngine>()?;
    module.add_class::<encoders::RGBGather>()?;
    module.add_class::<hue::HueEngine>()?;
    module.add_function(wrap_pyfunction!(engine_info, module)?)?;
    module.add_function(wrap_pyfunction!(input::common_pixels, module)?)?;
    module.add_function(wrap_pyfunction!(encoders::encode_adalight, module)?)?;
    module.add_function(wrap_pyfunction!(awa::encode_awa, module)?)?;
    module.add_function(wrap_pyfunction!(encoders::encode_openrgb, module)?)?;
    module.add_function(wrap_pyfunction!(encoders::encode_hue, module)?)?;
    module.add_function(wrap_pyfunction!(encoders::encode_govee, module)?)?;
    module.add_function(wrap_pyfunction!(encoders::encode_yeelight, module)?)?;
    module.add_function(wrap_pyfunction!(
        encoders::encode_nanoleaf_anim_data,
        module
    )?)?;
    Ok(())
}

use pyo3::{
    exceptions::{PyOSError, PyRuntimeError, PyValueError},
    prelude::*,
};
use std::sync::{Arc, Mutex};

/// One sACN source: a socket, and the universes that its parts share.
#[pyclass]
pub struct Engine {
    inner: Arc<Mutex<Sender<Transport>>>,
    remap: Option<SocketAddrV4>,
}
/// The channels of one light in the universes of an `Engine`.
#[pyclass]
pub struct EnginePart {
    engine: Arc<Mutex<Sender<Transport>>>,
    part: usize,
    levels: Mutex<Levels>,
    count: usize,
}
impl Sends for Sender<Transport> {
    fn keep_gil(&mut self, let_go: Option<LetGo>) {
        self.transport.keep_gil(let_go);
    }
}
/// The sockets an E1.31 engine needs. Unicast sends every universe and its
/// sync to one receiver, which its socket connects to; only discovery, which
/// is multicast by definition, still goes to its group, over a second socket.
/// Multicast and a broadcast have no one receiver. A loopback override takes
/// discovery too, so everything goes to the one receiver.
fn e131_destinations(
    receiver: Option<SocketAddrV4>,
    remap: Option<SocketAddrV4>,
    broadcast: bool,
) -> Destinations {
    match (remap, receiver) {
        (Some(remap), _) => Destinations::Receiver(remap),
        (None, Some(receiver)) if !broadcast => Destinations::ReceiverAndGroups(receiver),
        _ => Destinations::Groups,
    }
}
#[pymethods]
impl EnginePart {
    /// Put a frame into the next picture. Sends nothing.
    fn fill(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<()> {
        self.put(py, Input::new(frame)?, |_| Ok(()))
    }
    /// Put a frame into the next picture and send that, with no other call in between.
    /// False if it was left out as unchanged.
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        self.put(py, Input::new(frame)?, |sender| {
            sender.send().map_err(send_error)
        })
    }
    /// Like fill and send, for a frame as `Input::common` takes it. False and None for
    /// another: nothing was done.
    fn fill_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let Some((input, _)) = Input::common(frame, self.count, None) else {
            return Ok(false);
        };
        self.put(py, input, |_| Ok(())).and(Ok(true))
    }
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<Option<bool>> {
        let Some((input, _)) = Input::common(frame, self.count, None) else {
            return Ok(None);
        };
        self.put(py, input, |sender| sender.send().map_err(send_error))
            .map(Some)
    }
    fn _test_hold_lock(&self, py: Python<'_>, gate: &test_gate::TestLockGate) -> PyResult<()> {
        gate.hold_lock(py, &self.levels)
    }
    /// Take the part out: its channels go dark at once. `discovery` names the
    /// universes that are left. Gives the error if the dark packets can't go out.
    fn remove(&self, py: Python<'_>, discovery: Vec<Vec<u8>>) -> PyResult<Option<String>> {
        let mut sender = lock(py, &self.engine)?;
        let sender = &mut *sender;
        sender
            .set_discovery(discovery)
            .map_err(PyValueError::new_err)?;
        Ok(py.detach(|| sender.remove(self.part)))
    }
}
impl EnginePart {
    fn put<R: Send>(
        &self,
        py: Python<'_>,
        mut input: Input,
        then: impl FnOnce(&mut Sender<Transport>) -> PyResult<R> + Send,
    ) -> PyResult<R> {
        let result = {
            let mut levels = input.lock(py, &self.levels)?;
            let kind = levels.snapshot(py, &input)?;
            pace::part_work(
                py,
                &mut *levels,
                self.count,
                &self.engine,
                |levels, engine| {
                    let bytes = levels.convert(kind).map_err(PyValueError::new_err)?;
                    engine.with(|sender| {
                        if sender.closed {
                            return Err(PyRuntimeError::new_err("sender closed"));
                        }
                        if !sender.universes.fill(self.part, bytes) {
                            return Err(PyRuntimeError::new_err("part removed"));
                        }
                        then(sender)
                    })
                },
            )
        };
        input.release(py); // The exporter's release may send again; the locks are free.
        result
    }
}
#[pymethods]
impl Engine {
    fn _test_hold_lock(&self, py: Python<'_>, gate: &test_gate::TestLockGate) -> PyResult<()> {
        gate.hold_lock(py, &self.inner)
    }

    fn _test_loopback_multicast(&self, py: Python<'_>) -> PyResult<()> {
        let sender = lock(py, &self.inner)?;
        sender
            .transport
            .socket()?
            .loopback_multicast()
            .map_err(os_error)
    }

    fn _test_broadcast(&self, py: Python<'_>) -> PyResult<bool> {
        let sender = lock(py, &self.inner)?;
        sender.transport.socket()?.broadcast().map_err(os_error)
    }

    /// To one receiver, a broadcast address, or with None to the multicast groups. An
    /// empty `sync` stands for none.
    #[new]
    #[pyo3(signature=(destination,sync,broadcast=false,mode="socket",backend="batched",batch_size=64,override_destination=None,clock=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        destination: Option<SocketDestination>,
        sync: Vec<u8>,
        broadcast: bool,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let remap = SocketDestination::loopback(override_destination)?;
        let receiver = destination
            .map(|d| d.ipv4("invalid IPv4 destination"))
            .transpose()?;
        let destinations = e131_destinations(receiver, remap, broadcast);
        let transport = Transport::open(destinations, broadcast, mode, backend, batch_size)?;
        let clock = Clock::new(clock.map(python_clock));
        let sender =
            Sender::new(transport, receiver, sync, remap, clock).map_err(PyOSError::new_err)?;
        Ok(Self {
            inner: Arc::new(Mutex::new(sender)),
            remap,
        })
    }
    /// Add a part: a packet template and a destination for each of its universes from
    /// `universe` on, and the discovery packets that name them with all others.
    #[pyo3(signature=(universe,templates,destinations,discovery,count,universe_size=512,start_channel=1,pixels_per_device=0,pre_amble=vec![],post_amble=vec![],color_order="RGB",white_mode=None))]
    // Mirrors setup-only binding arguments; grouping would obscure the public ABI.
    #[allow(clippy::too_many_arguments)]
    fn add(
        &self,
        py: Python<'_>,
        universe: u16,
        templates: Vec<Vec<u8>>,
        destinations: Vec<SocketDestination>,
        discovery: Vec<Vec<u8>>,
        count: usize,
        universe_size: usize,
        start_channel: usize,
        pixels_per_device: usize,
        pre_amble: Vec<u8>,
        post_amble: Vec<u8>,
        color_order: &str,
        white_mode: Option<&str>,
    ) -> PyResult<EnginePart> {
        let color = Color::new(color_order, white_mode).map_err(PyValueError::new_err)?;
        let first_channel = start_channel
            .checked_sub(1)
            .ok_or_else(|| PyValueError::new_err("channels count from 1"))?;
        let placement = Placement::new(
            count,
            color,
            pixels_per_device,
            first_channel,
            universe_size,
            &pre_amble,
            &post_amble,
        )
        .map_err(PyValueError::new_err)?;
        if templates.iter().any(|p| p.len() != 638) {
            return Err(PyValueError::new_err("invalid E1.31 templates"));
        }
        let destinations = destinations
            .iter()
            .map(|d| Ok(self.remap.unwrap_or(d.ipv4("invalid IPv4 destination")?)))
            .collect::<PyResult<Vec<SocketAddrV4>>>()?;
        let levels = Levels::new(count, color).map_err(PyValueError::new_err)?;
        let mut sender = lock(py, &self.inner)?;
        if sender.closed {
            return Err(PyRuntimeError::new_err("sender closed"));
        }
        sender
            .set_discovery(discovery)
            .map_err(PyValueError::new_err)?;
        let part = sender
            .universes
            .add(universe, placement, templates, &destinations)
            .map_err(PyValueError::new_err)?;
        Ok(EnginePart {
            engine: Arc::clone(&self.inner),
            part,
            levels: Mutex::new(levels),
            count,
        })
    }
    /// Send one picture of all parts. False if there is nothing to show yet.
    fn send(&self, py: Python<'_>) -> PyResult<bool> {
        let result = {
            let mut guard = lock(py, &self.inner)?;
            if guard.closed {
                return Err(PyRuntimeError::new_err("sender closed"));
            }
            let sender = &mut *guard;
            pace::work(py, sender, 0, |sender| sender.send())
        };
        result.map_err(send_error)
    }
    fn connect(&self, py: Python<'_>) -> PyResult<()> {
        let sender = &mut *lock(py, &self.inner)?;
        if sender.closed {
            return Err(PyRuntimeError::new_err("sender closed"));
        }
        py.detach(|| sender.transport.connect()).map_err(os_error)
    }
    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        let sender = &mut *lock(py, &self.inner)?;
        pace::work(py, sender, 0, |sender| sender.service(now)).map_err(send_error)
    }
    /// Gives the error if the end of the streams can't go out.
    fn close(&self, py: Python<'_>, blackout: bool) -> PyResult<Option<String>> {
        let sender = &mut *lock(py, &self.inner)?;
        Ok(py.detach(|| sender.close(blackout)))
    }
    #[getter]
    fn connected(&self, py: Python<'_>) -> PyResult<bool> {
        let sender = lock(py, &self.inner)?;
        Ok(!sender.closed && sender.transport.connected())
    }
    #[getter]
    fn closed(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(lock(py, &self.inner)?.closed)
    }
    fn counters(&self, py: Python<'_>) -> PyResult<(u64, u64, u64)> {
        Ok(lock(py, &self.inner)?.counters.all())
    }
    /// Backend, configured chunk size, syscall submissions and readiness waits.
    fn transport_info(&self, py: Python<'_>) -> PyResult<TransportInfo> {
        Ok(lock(py, &self.inner)?.transport.info())
    }
    fn captures(&self, py: Python<'_>) -> PyResult<Vec<(Vec<u8>, String)>> {
        Ok(lock(py, &self.inner)?.transport.captures())
    }
    fn committed_copy(&self, py: Python<'_>) -> PyResult<Vec<Vec<u8>>> {
        let mut sender = lock(py, &self.inner)?;
        Ok(sender.universes.packets(Bank::Committed).1.to_vec())
    }
}

#[cfg(fuzzing)]
#[path = "../fuzz/python/mod.rs"]
pub mod fuzz;
