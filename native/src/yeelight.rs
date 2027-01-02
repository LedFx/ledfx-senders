//! One color for a Yeelight lamp: over its UDP session, paced, or as the lines for the
//! connection of its music mode. Finding the lamp stays outside.
//! By the maker's Inter-Operation Specification and its extension for UDP, R2.
use crate::{
    clock::{Clock, python_clock},
    destination::SocketDestination,
    encoders::{Channels, SendError},
    input::Input,
    output::{Output, lock},
    pace::{self, Sends},
    transport::{DatagramTransport, LetGo, Transport, os_error},
};
use pyo3::{
    exceptions::{PyRuntimeError, PyValueError},
    prelude::*,
};
use std::{
    io::{self, Write},
    sync::Mutex,
    time::Instant,
};

type Token = [u8; 32];

/// Seconds between two messages on average: lamps were seen to take 30 a second, and
/// to lose half of 40.
const MESSAGE_INTERVAL: f64 = 0.05;
/// The specification's: "once every 10s".
const KEEP_ALIVE_INTERVAL: f64 = 10.0;
/// A lamp is taken to have forgotten a session when so many keep-alives in a row have no
/// answer. The specification gives up after more than 4, the maker's client after 3.
const MISSING_ANSWERS: u32 = 2;
/// How long an answer may take.
const ANSWER_TIME: f64 = 1.0;
/// A lamp has four sessions, and each question can open another.
const QUESTION_INTERVAL: f64 = 1.0;
/// No frame is answered, so what the lamp shows is sent again. One model ignores
/// "off" for 1.05 seconds after a color, so the next one has to come later than that. And
/// `service` is to be called every 1.5 seconds: this is four fifths of it, as in
/// `due_after`.
const REFRESH_INTERVAL: f64 = 1.2;

/// The lamp's command for a color, by the name in its list of supported methods.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Method {
    Scene,
    BackScene,
    /// A back light without scenes: its power and brightness are commands of their own.
    BackRgb,
}
impl Method {
    pub(crate) fn new(name: &str) -> Result<Self, &'static str> {
        match name {
            "set_scene" => Ok(Self::Scene),
            "bg_set_scene" => Ok(Self::BackScene),
            "bg_set_rgb" => Ok(Self::BackRgb),
            _ => Err("method must be set_scene, bg_set_scene or bg_set_rgb"),
        }
    }
    fn prefix(self) -> &'static str {
        if self == Self::Scene { "" } else { "bg_" }
    }
}

/// A color at full strength, and how bright, in percent. A lamp takes only hue and
/// saturation from the color, so a dark one would shine as brightly as any.
#[derive(Clone, Copy, Debug, PartialEq)]
struct Light {
    rgb: u32,
    brightness: u8,
}
impl Light {
    /// As dark as a lamp goes while it is on. Color 0 is not sent: some ignore it.
    const DIMMEST: Self = Self {
        rgb: 1,
        brightness: 1,
    };
    /// None for black, which no brightness shows: the least is 1.
    fn new(rgb: [u8; 3]) -> Option<Self> {
        let peak = u32::from(rgb[0].max(rgb[1]).max(rgb[2]));
        if peak == 0 {
            return None;
        }
        let rounded = |value: u32, divisor: u32| (value * 2 + divisor) / (divisor * 2);
        Some(Self {
            rgb: rgb.iter().fold(0, |all, &level| {
                all << 8 | rounded(u32::from(level) * 255, peak)
            }),
            brightness: rounded(peak * 100, 255).max(1) as u8,
        })
    }
}

/// What the lamp was last told to show.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Shown {
    Unknown,
    Off,
    Lit(Light),
}

#[derive(Clone, Copy, Debug, PartialEq)]
enum Command {
    NewSession,
    KeepAlive,
    Power(bool),
    Brightness(u8),
    Rgb(u32),
    Scene(Light),
}

/// What turns the lamp from what it shows to this light.
fn light_commands(method: Method, light: Light, shown: Shown, commands: &mut Vec<Command>) {
    if method != Method::BackRgb {
        // A scene also switches the lamp on.
        commands.push(Command::Scene(light));
        return;
    }
    let old = match shown {
        Shown::Lit(old) => Some(old),
        Shown::Unknown | Shown::Off => {
            commands.push(Command::Power(true));
            None
        }
    };
    if old.map(|old| old.brightness) != Some(light.brightness) {
        commands.push(Command::Brightness(light.brightness));
    }
    if old.map(|old| old.rgb) != Some(light.rgb) {
        commands.push(Command::Rgb(light.rgb));
    }
}

/// Black is "off", as in the maker's own client. A lamp may ignore that just after a
/// color, so one that is lit is dimmed first.
fn black_commands(method: Method, shown: Shown, commands: &mut Vec<Command>) {
    if matches!(shown, Shown::Lit(_)) {
        light_commands(method, Light::DIMMEST, shown, commands);
    }
    commands.push(Command::Power(false));
}

/// Add one message with its line end. The token makes it one of a UDP session.
fn write_message(
    out: &mut Vec<u8>,
    method: Method,
    command: Command,
    id: u32,
    token: Option<&Token>,
) {
    let back = method.prefix();
    let written = match command {
        Command::NewSession => {
            write!(out, r#"{{"id":{id},"method":"udp_sess_new","params":[]"#)
        }
        Command::KeepAlive => write!(
            out,
            r#"{{"id":{id},"method":"udp_sess_keep_alive","params":["keeplive_interval","10"]"#
        ),
        Command::Power(on) => {
            let power = if on { "on" } else { "off" };
            write!(
                out,
                r#"{{"id":{id},"method":"{back}set_power","params":["{power}","sudden",0]"#
            )
        }
        Command::Brightness(brightness) => write!(
            out,
            r#"{{"id":{id},"method":"{back}set_bright","params":[{brightness},"sudden",0]"#
        ),
        Command::Rgb(rgb) => write!(
            out,
            r#"{{"id":{id},"method":"{back}set_rgb","params":[{rgb},"sudden",0]"#
        ),
        Command::Scene(Light { rgb, brightness }) => {
            // The maker's UDP client adds the duration and the effect. The
            // specification has neither, and older lamps are said to refuse them.
            let change = if token.is_some() {
                r#",0,"sudden""#
            } else {
                ""
            };
            write!(
                out,
                r#"{{"id":{id},"method":"{back}set_scene","params":["color",{rgb},{brightness}{change}]"#
            )
        }
    };
    written.expect("writing to a Vec cannot fail");
    if let Some(token) = token {
        out.extend_from_slice(br#","token":""#);
        out.extend_from_slice(token);
        out.push(b'"');
    }
    out.extend_from_slice(b"}\r\n");
}

struct State<T: DatagramTransport> {
    method: Method,
    /// None until the lamp has opened a session. It takes the token only from the
    /// socket that asked for it, so the session is opened here.
    token: Option<Token>,
    asked_for_token: bool,
    /// Before this time no question for a session goes out.
    next_question_at: f64,
    next_id: u32,
    /// What the newest frame shows, also if it did not go out.
    wanted: Option<Shown>,
    shown: Shown,
    /// When the lamp was last told everything, also what had not changed.
    told_at: f64,
    /// Before this time no frame goes out.
    next_frame_at: f64,
    /// None until something is sent in this session.
    keep_alive_at: Option<f64>,
    unanswered: u32,
    /// Whether the system reported the lamp gone, and nothing came from it since.
    is_gone: bool,
    /// An error that `connected` has met, for the next call that may raise it.
    report: Option<io::Error>,
    channels: Channels,
    output: Output<T>,
}
impl<T: DatagramTransport> State<T> {
    fn new(method: Method, output: Output<T>) -> Self {
        Self {
            method,
            token: None,
            asked_for_token: false,
            next_question_at: f64::NEG_INFINITY,
            next_id: 1,
            wanted: None,
            shown: Shown::Unknown,
            told_at: f64::NEG_INFINITY,
            next_frame_at: f64::NEG_INFINITY,
            keep_alive_at: None,
            unanswered: 0,
            is_gone: false,
            report: None,
            channels: Channels::default(),
            output,
        }
    }

    /// Ask the lamp for a session, unless there is one or it was just asked. Returns
    /// whether there is one. A dead one is used until the answer is here.
    fn connect(&mut self, now: f64) -> io::Result<bool> {
        self.receive()?;
        if self.is_open(now) {
            return Ok(true);
        }
        if now >= self.next_question_at {
            self.transmit(&[Command::NewSession])?;
            self.asked_for_token = true;
            self.next_question_at = now + QUESTION_INTERVAL;
        }
        Ok(false)
    }

    /// Whether there is a session and the lamp answers, as far as it can be known.
    fn connected(&mut self, now: f64) -> bool {
        if self.output.closed {
            return false;
        }
        if self.report.is_none() {
            self.report = self.receive().err();
        }
        self.report.is_none() && self.is_open(now)
    }

    fn is_open(&self, now: f64) -> bool {
        // The newest keep-alive may still be on its way.
        let is_new = self
            .keep_alive_at
            .is_some_and(|next| now < next - KEEP_ALIVE_INTERVAL + ANSWER_TIME);
        let missing = self.unanswered.saturating_sub(u32::from(is_new));
        self.token.is_some() && !self.is_gone && missing < MISSING_ANSWERS
    }

    /// Take the answers that wait.
    fn receive(&mut self) -> io::Result<()> {
        if let Some(error) = self.report.take() {
            return Err(error);
        }
        let mut answers = Vec::new();
        let received = self
            .output
            .transport
            .receive(&mut |answer| answers.push(answer.to_vec()));
        for answer in &answers {
            self.take_answer(answer);
        }
        received.inspect_err(|_| self.lost())
    }

    fn take_answer(&mut self, answer: &[u8]) {
        let has = |text: &[u8]| answer.windows(text.len()).any(|part| part == text);
        if has(br#""udp_sess_token""#) {
            if let Some(token) = find_token(answer)
                && self.asked_for_token
            {
                self.token = Some(token);
                self.asked_for_token = false;
                self.shown = Shown::Unknown;
                self.keep_alive_at = None;
                self.unanswered = 0;
                self.is_gone = false;
            }
        } else if has(br#""result""#) && self.token.is_some_and(|token| has(&token)) {
            // Only the keep-alive gets such an answer.
            self.unanswered = 0;
            self.is_gone = false;
        }
    }

    /// Send the commands as one message each.
    fn transmit(&mut self, commands: &[Command]) -> io::Result<()> {
        let mut messages = Vec::with_capacity(commands.len());
        for &command in commands {
            let mut message = Vec::with_capacity(160);
            let token = self
                .token
                .as_ref()
                .filter(|_| command != Command::NewSession);
            write_message(&mut message, self.method, command, self.next_id, token);
            messages.push(message);
            self.next_id = self.next_id % i32::MAX as u32 + 1;
        }
        self.output
            .send_frame(&messages)
            .inspect_err(|_| self.lost())
    }

    /// A lamp that is gone gets its first frame at once when it is back.
    fn lost(&mut self) {
        self.shown = Shown::Unknown;
        self.next_frame_at = f64::NEG_INFINITY;
        self.is_gone = true;
    }

    /// Show the snapshot in `channels`.
    fn send(&mut self, now: f64) -> Result<bool, SendError> {
        let pixels = self.channels.convert().map_err(SendError::Frame)?;
        let light = Light::new([pixels[0], pixels[1], pixels[2]]);
        self.wanted = Some(light.map_or(Shown::Off, Shown::Lit));
        self.service(now, false).map_err(SendError::Transport)
    }

    /// Send the newest frame, and the keep-alive when it is time. Returns whether the
    /// frame went out: not without a session, nor if the lamp shows it or had one just now.
    /// With `again` it goes out as if the lamp showed something else.
    fn service(&mut self, now: f64, again: bool) -> io::Result<bool> {
        if self.output.closed {
            return Ok(false);
        }
        if again {
            self.shown = Shown::Unknown;
        }
        self.receive()?;
        if self.token.is_none() {
            return Ok(false);
        }

        let mut commands = Vec::with_capacity(4);
        let asks = now >= *self.keep_alive_at.get_or_insert(now + KEEP_ALIVE_INTERVAL);
        if asks {
            commands.push(Command::KeepAlive);
        }
        let is_stale = now - self.told_at >= REFRESH_INTERVAL;
        let next = self
            .wanted
            .filter(|&wanted| (wanted != self.shown || is_stale) && now >= self.next_frame_at);
        let changes_only = matches!((self.method, self.shown, next),
            (Method::BackRgb, Shown::Lit(_), Some(Shown::Lit(_))) if !is_stale);
        match next {
            Some(Shown::Lit(light)) => {
                let shown = if changes_only {
                    self.shown
                } else {
                    Shown::Unknown
                };
                light_commands(self.method, light, shown, &mut commands);
            }
            Some(_) => black_commands(self.method, self.shown, &mut commands),
            None => {}
        }
        if commands.is_empty() {
            return Ok(false);
        }
        self.transmit(&commands)?;

        // A caller that is late once may catch up by one message, not by more.
        self.next_frame_at = self.next_frame_at.max(now - MESSAGE_INTERVAL)
            + MESSAGE_INTERVAL * commands.len() as f64;
        if asks {
            self.keep_alive_at = Some(now + KEEP_ALIVE_INTERVAL);
            self.unanswered = self.unanswered.saturating_add(1);
        }
        if let Some(shown) = next {
            self.shown = shown;
            if !changes_only {
                self.told_at = now;
            }
        }
        Ok(next.is_some())
    }

    /// "Off" doesn't wait for the pace.
    fn close(&mut self, blackout: bool) {
        if blackout && !self.output.closed && self.token.is_some() {
            let mut commands = Vec::with_capacity(4);
            black_commands(self.method, self.shown, &mut commands);
            // The lamp may be gone already. The counters have the error.
            let _ = self.transmit(&commands);
        }
        self.output.close();
    }
}

/// The 32 hexadecimal digits after `"token":`, with or without spaces.
fn find_token(answer: &[u8]) -> Option<Token> {
    let key = br#""token""#;
    let start = answer.windows(key.len()).position(|part| part == key)?;
    let value = answer[start + key.len()..].trim_ascii_start();
    let value = value.strip_prefix(b":")?.trim_ascii_start();
    let (token, rest) = value.strip_prefix(b"\"")?.split_first_chunk()?;
    let token: &Token = token;
    (rest.starts_with(b"\"") && token.iter().all(u8::is_ascii_hexdigit)).then_some(*token)
}

impl Sends for Engine {
    fn keep_gil(&mut self, let_go: Option<LetGo>) {
        self.state.output.transport.keep_gil(let_go);
    }
}

#[pyclass]
pub struct YeelightEngine {
    inner: Mutex<Engine>,
}
struct Engine {
    state: State<Transport>,
    clock: Clock,
}
impl Engine {
    fn now(&self) -> f64 {
        self.clock.seconds(Instant::now())
    }
}
impl YeelightEngine {
    fn send_input(&self, py: Python<'_>, mut input: Input, kind: u8) -> PyResult<bool> {
        let result = {
            let engine = &mut *input.lock(py, &self.inner)?;
            engine.state.output.check_open()?;
            if engine.state.token.is_none() && !engine.state.asked_for_token {
                return Err(PyRuntimeError::new_err("call connect() first"));
            }
            engine.state.channels.snapshot(py, &input, kind, 3)?;
            pace::work(py, engine, 3, |engine| engine.state.send(engine.now()))
        };
        input.release(py);
        Ok(result?)
    }
}
#[pymethods]
impl YeelightEngine {
    #[new]
    #[pyo3(signature=(destination, method, mode="socket", backend="batched", batch_size=64, override_destination=None, clock=None))]
    fn new(
        destination: SocketDestination,
        method: &str,
        mode: &str,
        backend: &str,
        batch_size: usize,
        override_destination: Option<SocketDestination>,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let receiver = destination.receiver(override_destination)?;
        let method = Method::new(method).map_err(PyValueError::new_err)?;
        let output = Output::open(receiver, mode, backend, batch_size)?;
        Ok(Self {
            inner: Mutex::new(Engine {
                state: State::new(method, output),
                clock: Clock::new(clock.map(python_clock)),
            }),
        })
    }
    /// Send a frame as `Input::common` takes it. None for another: nothing was done.
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<Option<bool>> {
        let Some((input, kind)) = Input::common(frame, 3, Some(3)) else {
            return Ok(None);
        };
        self.send_input(py, input, kind).map(Some)
    }
    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let input = Input::new(frame)?;
        let kind = input.kind().unwrap_or(2);
        self.send_input(py, input, kind)
    }
    /// Asks for a session if there is none, and never waits. Returns whether there is one.
    fn connect(&self, py: Python<'_>) -> PyResult<bool> {
        let engine = &mut *lock(py, &self.inner)?;
        engine.state.output.check_open()?;
        py.detach(|| engine.state.connect(engine.now()))
            .map_err(os_error)
    }
    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        let engine = &mut *lock(py, &self.inner)?;
        pace::work(py, engine, 3, |engine| {
            engine.state.service(engine.now(), now)
        })
        .map_err(os_error)
    }
    /// What `receive` does with a datagram, for a transport that has none.
    fn _test_answer(&self, py: Python<'_>, answer: &[u8]) -> PyResult<()> {
        lock(py, &self.inner)?.state.take_answer(answer);
        Ok(())
    }
    fn close(&self, py: Python<'_>, blackout: bool) -> PyResult<()> {
        let engine = &mut *lock(py, &self.inner)?;
        py.detach(|| engine.state.close(blackout));
        Ok(())
    }
    /// Reads the answers that wait first.
    #[getter]
    fn connected(&self, py: Python<'_>) -> PyResult<bool> {
        let engine = &mut *lock(py, &self.inner)?;
        // It never waits for an answer.
        Ok(pace::work(py, engine, 3, |engine| {
            engine.state.connected(engine.now())
        }))
    }
    #[getter]
    fn closed(&self, py: Python<'_>) -> PyResult<bool> {
        Ok(lock(py, &self.inner)?.state.output.closed)
    }
    fn captures(&self, py: Python<'_>) -> PyResult<Vec<(Vec<u8>, String)>> {
        Ok(lock(py, &self.inner)?.state.output.transport.captures())
    }
    fn _test_hold_lock(
        &self,
        py: Python<'_>,
        gate: &crate::test_gate::TestLockGate,
    ) -> PyResult<()> {
        gate.hold_lock(py, &self.inner)
    }
}

/// The lines that show one pixel on a lamp in music mode, whatever it showed before.
pub(crate) fn music_lines(
    method: Method,
    rgb: [u8; 3],
    message_id: u32,
    off_for_black: bool,
) -> Vec<u8> {
    let mut commands = Vec::with_capacity(3);
    match Light::new(rgb) {
        None if off_for_black => black_commands(method, Shown::Unknown, &mut commands),
        light => light_commands(
            method,
            light.unwrap_or(Light::DIMMEST),
            Shown::Unknown,
            &mut commands,
        ),
    }
    let mut lines = Vec::with_capacity(commands.len() * 80);
    for command in commands {
        write_message(&mut lines, method, command, message_id, None);
    }
    lines
}

#[cfg(test)]
#[path = "../tests/yeelight.rs"]
mod tests;

#[cfg(fuzzing)]
#[path = "../fuzz/python/yeelight.rs"]
pub mod fuzz;
