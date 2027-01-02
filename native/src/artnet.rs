//! Art-Net: ArtDmx packets of universes that several parts can share, and ArtSync.
//! Wire padding never changes the logical stride.
//! After the specification of Art-Net 4, document revision 1.4dp of 23 October 2025.
use crate::{
    clock::{Clock, due_after, python_clock},
    color::{self, Color, White},
    convert::Level,
    destination::SocketDestination,
    input::Input,
    original::Original,
    output::{Output, lock, with_descriptors},
    pace::{self, Sends},
    transport::{
        Datagram, DatagramTransport, Deadline, Destinations, LetGo, Transport, TransportInfo,
        os_error,
    },
    universes::{Bank, Placement, Universe, Universes},
};
use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
};
use std::{
    io,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

/// Where the levels begin in an ArtDmx packet.
const LEVELS: usize = 18;
/// How often `service` is to be called. The specification recommends to repeat a picture
/// every 0.8 to 1.0 s, and WLED lets go after 2.5 s.
const SERVICE_INTERVAL: Duration = Duration::from_millis(800);
/// A node shows the last levels of a universe for good, and a packet can get lost. So the
/// last of a universe, which are dark, go out this often.
const GOODBYES: u8 = 3;

/// A packet of a universe without levels. It has at least two channels, and with `even`
/// an even number of them.
fn template(universe: u16, size: usize, even: bool) -> Vec<u8> {
    let wire = (size + usize::from(even && size % 2 == 1)).max(2);
    let mut p = vec![0; LEVELS + wire];
    p[..12].copy_from_slice(b"Art-Net\0\x00\x50\x00\x0e");
    p[14..16].copy_from_slice(&universe.to_le_bytes());
    p[16..18].copy_from_slice(&(wire as u16).to_be_bytes());
    p
}

/// One frame: the caller's levels as they came, and the bytes to send.
struct Frame {
    color: Color,
    input: Original,
    /// The levels as bytes, for a light that gets a white of its own.
    given: Vec<u8>,
    bytes: Vec<u8>,
    floats: Vec<f32>,
    doubles: Vec<f64>,
}
impl Frame {
    /// For frames of `count` levels.
    fn new(count: usize, color: Color) -> Result<Self, &'static str> {
        let sent = color.sent_count(count)?;
        let given = if color.white == White::Given {
            count
        } else {
            0
        };
        Ok(Self {
            color,
            input: Original::default(),
            given: vec![0; given],
            bytes: vec![0; sent],
            floats: vec![0.0; sent],
            doubles: vec![0.0; sent],
        })
    }
    /// The bytes to send. `ready` says that the input is in color order, with white.
    fn convert(&mut self, ready: bool) -> Result<&[u8], &'static str> {
        let as_it_is = self.color.keeps_frame();
        if ready || (self.input.kind == 0 && as_it_is) {
            return Ok(&self.input.bytes);
        }
        let Color { order, white } = self.color;
        // The white comes out of the levels as given, and only then they become bytes.
        macro_rules! floating {
            ($levels:ident, $transform:path) => {{
                if self.input.$levels.iter().any(|level| level.is_nan()) {
                    return Err("a level is NaN");
                }
                $transform(&self.input.$levels, &mut self.$levels, order, white);
                // NaN is now infinite light less infinite white: 0, as the kernel writes.
                Level::clamp_all(&self.$levels, &mut self.bytes);
            }};
        }
        match self.input.kind {
            _ if as_it_is => self.input.encode(&mut self.bytes)?,
            0 => self.color.apply(&self.input.bytes, &mut self.bytes),
            _ if white == White::Given => {
                self.input.encode(&mut self.given)?;
                self.color.apply(&self.given, &mut self.bytes);
            }
            1 => floating!(floats, color::f32),
            _ => floating!(doubles, color::f64),
        }
        Ok(&self.bytes)
    }
}
/// Asks the receiver to show the universes it has got since the last one, all at once:
/// OpSync, protocol version 14, and two bytes without a meaning.
const ART_SYNC: &[u8; 14] = b"Art-Net\0\x00\x52\x00\x0e\x00\x00";

/// The sequence numbers of a universe go from 1 to 255, as 0 says that a packet has
/// none.
fn next_sequence(sequence: u8) -> u8 {
    sequence.checked_add(1).unwrap_or(1)
}

struct State<T: DatagramTransport> {
    /// The `sequence` of a universe is the number it was last sent with, or 0. Receivers
    /// look for late packets in one universe at a time, so each has its own.
    universes: Universes,
    output: Output<T>,
    sync: bool,
    clock: Clock,
    /// Whether staging has a picture that has not gone out.
    unsent: bool,
    /// When a picture last went out.
    last: Option<Instant>,
}
impl<T: DatagramTransport> State<T> {
    fn new(output: Output<T>, sync: bool, clock: Clock) -> Self {
        Self {
            universes: Universes::new(LEVELS),
            output,
            sync,
            clock,
            unsent: false,
            last: None,
        }
    }
    fn add(
        &mut self,
        universe: usize,
        universe_size: usize,
        even: bool,
        placement: Placement,
    ) -> Result<usize, &'static str> {
        let count = placement.universes;
        if universe + count > 32768 {
            return Err("Art-Net channel layout exceeds universe 32767");
        }
        let first = universe as u16;
        let numbers = first..first + count as u16;
        // The other parts of a universe may need a longer packet, or an even one.
        let templates = numbers
            .clone()
            .map(|number| match self.universes.packet_size(number) {
                Some((length, others_even)) => {
                    let size = universe_size.max(length - LEVELS);
                    template(number, size, even || others_even)
                }
                None => template(number, universe_size, even),
            })
            .collect();
        let destinations = vec![self.output.destination; count];
        let part = self
            .universes
            .add(first, placement, templates, &destinations)?;
        for universe in self.universes.all() {
            universe.even |= even && numbers.contains(&universe.number);
        }
        Ok(part)
    }
    /// Send one picture of all parts. One without a new frame shows its last. False if
    /// there is nothing to show yet.
    fn send(&mut self) -> io::Result<bool> {
        self.universes.stage();
        self.unsent = true;
        self.transmit_staging(Instant::now())
    }
    fn transmit_staging(&mut self, now: Instant) -> io::Result<bool> {
        // Also what a remove() that failed could not turn dark.
        let picture = self.show(Bank::Staging, |u| u.live() || u.left())?;
        self.universes.commit();
        self.unsent = false;
        if picture {
            self.last = Some(self.clock.at(now));
        }
        Ok(picture)
    }
    /// Send the newest picture again when that is due, or with `again` in any case. Says
    /// whether it went out.
    fn service(&mut self, again: bool) -> io::Result<bool> {
        if self.output.closed {
            return Ok(false);
        }
        let now = Instant::now();
        if self.unsent {
            return self.transmit_staging(now);
        }
        let time = self.clock.at(now);
        let is_early = |last| !again && time - last < due_after(SERVICE_INTERVAL);
        if self.last.is_none_or(is_early) {
            return Ok(false);
        }
        let picture = self.show(Bank::Committed, |u| u.used)?;
        self.last = Some(time);
        Ok(picture)
    }
    /// Send the universes that `which` picks, with all whose last part is gone. Says
    /// whether it picked one.
    fn show(&mut self, bank: Bank, which: impl Fn(&Universe) -> bool) -> io::Result<bool> {
        let picked = self.transmit(bank, &mut Deadline::of_frame(), which);
        for universe in self.universes.all().iter_mut().filter(|u| u.left()) {
            // The system may report only now that earlier packets never arrived.
            universe.goodbyes = match picked {
                Ok(_) => universe.goodbyes.saturating_sub(1),
                Err(_) => GOODBYES,
            };
            universe.used = universe.goodbyes > 0;
        }
        picked
    }
    /// Send the packets of the universes that `which` picks, and then an ArtSync if it
    /// is on. Says whether it picked one.
    fn transmit(
        &mut self,
        bank: Bank,
        deadline: &mut Deadline,
        which: impl Fn(&Universe) -> bool,
    ) -> io::Result<bool> {
        with_descriptors!(self.universes.all().len(), |N| self
            .transmit_chunks::<N>(bank, deadline, which))
    }
    fn transmit_chunks<const N: usize>(
        &mut self,
        bank: Bank,
        deadline: &mut Deadline,
        which: impl Fn(&Universe) -> bool,
    ) -> io::Result<bool> {
        let output = &mut self.output;
        let (universes, packets) = self.universes.packets(bank);
        for (universe, p) in universes.iter().zip(packets.iter_mut()) {
            p[12] = next_sequence(universe.sequence);
        }
        let mut picked = false;
        let mut next = 0;
        while next < packets.len() {
            let mut indices = [0usize; N];
            let mut datagrams: [Datagram<'_>; N] = std::array::from_fn(|_| Datagram {
                bytes: &[],
                destination: output.destination,
            });
            let mut count = 0;
            while next < packets.len() && count < N {
                if which(&universes[next]) {
                    indices[count] = next;
                    datagrams[count].bytes = &packets[next];
                    count += 1;
                }
                next += 1;
            }
            if count == 0 {
                continue;
            }
            picked = true;
            match output.transport.send_batch(&datagrams[..count], deadline) {
                Ok(n) => {
                    for &i in &indices[..n] {
                        universes[i].sequence = packets[i][12];
                        universes[i].used = true;
                        output.counters.bytes += packets[i].len() as u64;
                    }
                    output.counters.datagrams += n as u64;
                    if n != count {
                        output.counters.errors += 1;
                        return Err(io::Error::new(io::ErrorKind::TimedOut, "partial UDP frame"));
                    }
                }
                Err(e) => {
                    output.counters.errors += 1;
                    return Err(e);
                }
            }
        }
        if self.sync && picked {
            output.send_before(deadline, &[ART_SYNC])?;
        }
        Ok(picked)
    }
    /// Take a part out. Its channels go dark at once; the others keep the picture that
    /// went out last. The next pictures repeat it for a universe without another part.
    /// If it fails, it gives the error, and they do it.
    fn remove(&mut self, part: usize) -> Option<String> {
        let numbers = self.universes.remove(part)?;
        if self.output.closed {
            return None;
        }
        for universe in self.universes.all().iter_mut().filter(|u| u.left()) {
            if numbers.contains(&usize::from(universe.number)) {
                universe.goodbyes = GOODBYES;
            }
        }
        let of_part = |u: &Universe| u.used && numbers.contains(&usize::from(u.number));
        self.show(Bank::Committed, |u| of_part(u) || u.left())
            .err()
            .map(|e| e.to_string())
    }
    /// Close the socket, after a dark picture with `blackout`. That goes out as often as
    /// a removed part does, as no picture comes after it. Gives the error if it can't.
    fn close(&mut self, blackout: bool) -> Option<String> {
        if self.output.closed {
            return None;
        }
        if blackout {
            self.universes.clear();
        }
        let deadline = &mut Deadline::of_frame();
        let which = |u: &Universe| u.left() || blackout && u.taken();
        let dark = (0..GOODBYES)
            .try_for_each(|_| self.transmit(Bank::Staging, deadline, which).and(Ok(())));
        self.output.close();
        dark.err().map(|e| e.to_string())
    }
}
impl Sends for State<Transport> {
    fn keep_gil(&mut self, let_go: Option<LetGo>) {
        self.output.transport.keep_gil(let_go);
    }
}

/// One Art-Net output: a socket, and the universes that its parts share.
#[pyclass]
pub struct ArtNetEngine {
    inner: Arc<Mutex<State<Transport>>>,
}
/// The channels of one light in the universes of an `ArtNetEngine`.
#[pyclass]
pub struct ArtNetEnginePart {
    engine: Arc<Mutex<State<Transport>>>,
    part: usize,
    frame: Mutex<Frame>,
    /// Levels in a frame, and for each LED, unless it is a raw universe.
    count: usize,
    each: Option<usize>,
    /// Bytes in a frame to send.
    sent_count: usize,
}
#[pymethods]
impl ArtNetEnginePart {
    /// Put a frame into the next picture. Sends nothing. One with the bytes to send, in
    /// color order and with white, goes in as it is.
    fn fill(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<()> {
        self.put(py, Input::new(frame)?, |_| Ok(()))
    }
    /// Put a frame into the next picture and send that, with no other call in between.
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<()> {
        self.put(py, Input::new(frame)?, |state| {
            state.send().and(Ok(())).map_err(os_error)
        })
    }
    /// Like fill and send, for a frame as `Input::common` takes it. False for another:
    /// nothing was done.
    fn fill_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let Some((input, _)) = Input::common(frame, self.count, self.each) else {
            return Ok(false);
        };
        self.put(py, input, |_| Ok(())).and(Ok(true))
    }
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let Some((input, _)) = Input::common(frame, self.count, self.each) else {
            return Ok(false);
        };
        self.put(py, input, |state| {
            state.send().and(Ok(())).map_err(os_error)
        })
        .and(Ok(true))
    }
    fn _test_hold_lock(
        &self,
        py: Python<'_>,
        gate: &crate::test_gate::TestLockGate,
    ) -> PyResult<()> {
        gate.hold_lock(py, &self.frame)
    }
    /// Take the part out: its channels go dark at once. Gives the error if that failed.
    fn remove(&self, py: Python<'_>) -> PyResult<Option<String>> {
        let mut state = lock(py, &self.engine)?;
        let state = &mut *state;
        Ok(py.detach(|| state.remove(self.part)))
    }
}
impl ArtNetEnginePart {
    fn put(
        &self,
        py: Python<'_>,
        mut input: Input,
        then: impl FnOnce(&mut State<Transport>) -> PyResult<()> + Send,
    ) -> PyResult<()> {
        let kind = input
            .kind()
            .ok_or_else(|| PyValueError::new_err("unsupported channel dtype"))?;
        // With white, a frame of red, green and blue is shorter than that.
        let ready = kind == 0 && self.count < self.sent_count && input.len() == self.sent_count;
        let result = {
            let mut frame = input.lock(py, &self.frame)?;
            let count = if ready { self.sent_count } else { self.count };
            frame.input.snapshot(py, &input, kind, count)?;
            pace::part_work(
                py,
                &mut *frame,
                self.count,
                &self.engine,
                |frame, engine| {
                    let bytes = frame.convert(ready).map_err(PyValueError::new_err)?;
                    engine.with(|state| {
                        state.output.check_open()?;
                        if !state.universes.fill(self.part, bytes) {
                            return Err(PyRuntimeError::new_err("part removed"));
                        }
                        then(state)
                    })
                },
            )
        };
        input.release(py);
        result
    }
}
#[pymethods]
impl ArtNetEngine {
    #[new]
    #[pyo3(signature=(destination,broadcast,sync=false,mode="socket",backend="batched",batch_size=64,override_destination=None,clock=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        destination: SocketDestination,
        broadcast: bool,
        sync: bool,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let clock = Clock::new(clock.map(python_clock));
        let receiver = destination.receiver(override_destination)?;
        // A broadcast has no one receiver to report gone.
        let destinations = if broadcast {
            Destinations::Groups
        } else {
            Destinations::Receiver(receiver)
        };
        let transport = Transport::open(destinations, broadcast, mode, backend, batch_size)?;
        let output = Output::new(transport, receiver);
        Ok(Self {
            inner: Arc::new(Mutex::new(State::new(output, sync, clock))),
        })
    }
    /// Add a part with frames of `count` levels, a row of an array for each LED if
    /// `by_led`. The caller has checked that no other part has its channels.
    #[pyo3(signature=(count,by_led,universe,universe_size,even_packet_size=true,start_channel=1,pixels_per_device=0,pre_amble=vec![],post_amble=vec![],color_order="RGB",white_mode=None))]
    #[allow(clippy::too_many_arguments)]
    fn add(
        &self,
        py: Python<'_>,
        count: usize,
        by_led: bool,
        universe: usize,
        universe_size: usize,
        even_packet_size: bool,
        start_channel: usize,
        pixels_per_device: usize,
        pre_amble: Vec<u8>,
        post_amble: Vec<u8>,
        color_order: &str,
        white_mode: Option<&str>,
    ) -> PyResult<ArtNetEnginePart> {
        if count == 0
            || count > 32768 * 512 * 4
            || universe >= 32768
            || !(1..=512).contains(&start_channel)
        {
            return Err(PyValueError::new_err(
                "invalid Art-Net layout or exceeds universe 32767",
            ));
        }
        let color = Color::new(color_order, white_mode).map_err(PyValueError::new_err)?;
        let frame = Frame::new(count, color).map_err(PyValueError::new_err)?;
        let placement = Placement::new(
            count,
            color,
            pixels_per_device,
            start_channel - 1,
            universe_size,
            &pre_amble,
            &post_amble,
        )
        .map_err(PyValueError::new_err)?;
        let mut state = lock(py, &self.inner)?;
        state.output.check_open()?;
        let part = state
            .add(universe, universe_size, even_packet_size, placement)
            .map_err(PyValueError::new_err)?;
        Ok(ArtNetEnginePart {
            engine: Arc::clone(&self.inner),
            part,
            count,
            each: by_led.then(|| color.given_channels()),
            sent_count: frame.bytes.len(),
            frame: Mutex::new(frame),
        })
    }
    /// Send one picture of all parts. False if there is nothing to show yet.
    fn send(&self, py: Python<'_>) -> PyResult<bool> {
        let result = {
            let mut state = lock(py, &self.inner)?;
            state.output.check_open()?;
            let state = &mut *state;
            pace::work(py, state, 0, |state| state.send())
        };
        result.map_err(os_error)
    }
    fn connect(&self, py: Python<'_>) -> PyResult<()> {
        let output = &mut lock(py, &self.inner)?.output;
        output.check_open()?;
        py.detach(|| output.transport.connect()).map_err(os_error)
    }
    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        let s = &mut *lock(py, &self.inner)?;
        pace::work(py, s, 0, |s| s.service(now)).map_err(os_error)
    }
    /// Gives the error if the dark picture can't go out.
    fn close(&self, py: Python<'_>, blackout: bool) -> PyResult<Option<String>> {
        let s = &mut *lock(py, &self.inner)?;
        Ok(py.detach(|| s.close(blackout)))
    }
    #[getter]
    fn connected(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(lock(py, &self.inner)?.output.connected())
    }
    fn _test_broadcast(&self, py: Python<'_>) -> PyResult<bool> {
        let state = lock(py, &self.inner)?;
        state
            .output
            .transport
            .socket()?
            .broadcast()
            .map_err(os_error)
    }
    fn _test_hold_lock(
        &self,
        py: Python<'_>,
        gate: &crate::test_gate::TestLockGate,
    ) -> PyResult<()> {
        gate.hold_lock(py, &self.inner)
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
        let mut state = lock(py, &self.inner)?;
        Ok(state.universes.packets(Bank::Committed).1.to_vec())
    }
}

#[cfg(test)]
#[path = "../tests/artnet.rs"]
mod tests;
