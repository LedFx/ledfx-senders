//! The Hue sender: HueStream messages over a DTLS session of its own. By the maker's
//! https://developers.meethue.com/hue-entertainment/hue-entertainment-api/
#![allow(dead_code)]
mod config;
mod io;
mod session;

use crate::{
    clock::{Clock, due_after, python_clock},
    deadline::Deadline,
    destination::IpDestination,
    encoders,
    input::Input,
    test_gate,
    transport::os_error,
};
use config::{Cancellation, HueConfig, HueError};
use io::Client;
use pyo3::{
    exceptions::{PyConnectionError, PyRuntimeError, PyTimeoutError, PyValueError},
    prelude::*,
};
use session::CLOSE_NOTIFY;
use std::net::{IpAddr, SocketAddr};
use std::sync::{
    Mutex, MutexGuard, TryLockError,
    atomic::{AtomicBool, AtomicU8, Ordering},
};
use std::time::{Duration, Instant};

/// `connect` was not called yet.
const NEW: u8 = 0;
const CONNECTED: u8 = 1;
/// The last session has ended, or could not be opened. `connect` opens a new one.
const LOST: u8 = 2;
/// By `close`, for good.
const CLOSED: u8 = 3;
const POLL: Duration = Duration::from_millis(20);
/// How often `service` is to be called. A bridge passes on 25 a second.
const SERVICE_INTERVAL: Duration = Duration::from_millis(40);
/// How many channels a message may have.
pub const MOST_CHANNELS: usize = 20;

pub fn error(error: HueError) -> PyErr {
    match error {
        HueError::Configuration(_) => PyValueError::new_err("invalid Hue configuration"),
        HueError::Protocol(_) => PyConnectionError::new_err("Hue DTLS operation failed"),
        HueError::Alert(code) => PyConnectionError::new_err(match code {
            CLOSE_NOTIFY => "the bridge has ended the session: was the area stopped?".into(),
            // Bad record, decryption failed and decrypt error.
            20 | 21 | 51 => "the bridge could not decrypt: is the client_key wrong?".into(),
            90 => "the bridge has as many sessions as it can".into(),
            115 => "the bridge doesn't know this psk_identity".into(),
            _ => format!("the bridge refused the session (TLS alert {code})"),
        }),
        HueError::Io(error) => os_error(error),
        HueError::Timeout => PyTimeoutError::new_err("Hue operation timed out"),
        HueError::Closed | HueError::Interrupted => PyRuntimeError::new_err("sender closed"),
        HueError::Unconnected => PyRuntimeError::new_err("call connect() first"),
        HueError::Lost => {
            PyConnectionError::new_err("the Hue session has ended: call connect() again")
        }
    }
}

fn duration(seconds: f64) -> Result<Duration, HueError> {
    let value = Duration::try_from_secs_f64(seconds)
        .map_err(|_| HueError::Configuration("invalid Hue timeout"))?;
    if Instant::now().checked_add(value).is_none() {
        return Err(HueError::Configuration("invalid Hue timeout"));
    }
    Ok(value)
}

/// A HueStream message without colors: one of each layout, for the sender and for
/// `encoders::encode_hue`.
pub struct HueLayout {
    template: Vec<u8>,
    count: usize,
}

impl HueLayout {
    pub fn new(identifier: &[u8], ids: &[u8], sequence: u8) -> Result<Self, HueError> {
        if identifier.len() != 36
            || !(1..=MOST_CHANNELS).contains(&ids.len())
            || ids.iter().enumerate().any(|(i, id)| ids[..i].contains(id))
            || identifier.iter().enumerate().any(|(i, b)| {
                if [8, 13, 18, 23].contains(&i) {
                    *b != b'-'
                } else {
                    !b.is_ascii_hexdigit()
                }
            })
        {
            return Err(HueError::Configuration("invalid Hue layout"));
        }
        let count = ids.len();
        let mut template = Vec::with_capacity(52 + count * 7);
        template.extend_from_slice(b"HueStream");
        template.extend_from_slice(&[2, 0, sequence, 0, 0, 0, 0]);
        template.extend_from_slice(identifier);
        for id in ids {
            template.extend_from_slice(&[*id, 0, 0, 0, 0, 0, 0]);
        }
        Ok(Self { template, count })
    }

    pub fn pack(&self, rgb: &[u8]) -> Vec<u8> {
        let template = self.template.clone();
        Self { template, ..*self }.into_packet(rgb)
    }

    /// For a layout of one frame only. Each level goes into both bytes of its channel.
    pub fn into_packet(mut self, rgb: &[u8]) -> Vec<u8> {
        for (channel, pixel) in self.template[52..]
            .as_chunks_mut::<7>()
            .0
            .iter_mut()
            .zip(rgb.as_chunks::<3>().0)
        {
            let [r, g, b] = *pixel;
            channel[1..].copy_from_slice(&[r, r, g, g, b, b]);
        }
        self.template
    }
}

struct Inner {
    /// For every session until `close`, which drops it.
    config: Option<HueConfig>,
    client: Option<Client>,
    /// The messages of the newest frame, also if it did not go out, or nothing.
    newest: Vec<Vec<u8>>,
    /// When it or one before last went out in this session.
    sent_at: Option<Instant>,
    clock: Clock,
}
impl Inner {
    /// Dropping the client closes its socket. This drops both of our copies of the key too,
    /// which overwrites them. One of rtc-dtls can stay, see docs/protocols/hue.md.
    fn dispose(&mut self) {
        self.client = None;
        self.config = None;
    }

    fn transmit(&mut self, limit: &mut Deadline, cancel: &Cancellation) -> Result<(), HueError> {
        let client = self.client.as_mut().ok_or(HueError::Lost)?;
        for message in &self.newest {
            client.send(message, limit, cancel)?;
        }
        self.sent_at = Some(self.clock.at(Instant::now()));
        Ok(())
    }

    fn is_due(&self, again: bool) -> bool {
        let now = self.clock.at(Instant::now());
        let is_late = |sent_at| now.duration_since(sent_at) >= due_after(SERVICE_INTERVAL);
        !self.newest.is_empty() && (again || self.sent_at.is_none_or(is_late))
    }
}

#[pyclass]
pub struct HueEngine {
    /// One for each message of a frame.
    layouts: Vec<HueLayout>,
    channels: usize,
    inner: Mutex<Inner>,
    /// Interrupts every call that waits. Only for `close`.
    cancel: Cancellation,
    /// Whether `close` gave up while another call had `inner`. That call then disposes.
    abandoned: AtomicBool,
    state: AtomicU8,
    send_timeout: Duration,
    close_timeout: Duration,
}

// Created before entering an operation closure. Its Drop runs after that
// closure's session guard has been released, including during unwinding.
struct CleanupOnExit<'a>(&'a HueEngine);
impl Drop for CleanupOnExit<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.end();
            self.0.abandoned.store(true, Ordering::SeqCst);
        }
        self.0.dispose_if_abandoned();
    }
}

impl HueEngine {
    #[allow(clippy::too_many_arguments)]
    fn build(
        address: IpAddr,
        port: u16,
        identity: &[u8],
        key: &[u8],
        identifier: &[u8],
        ids: &[u8],
        sequence: u8,
        send_timeout: f64,
        close_timeout: f64,
        clock: Clock,
    ) -> Result<Self, HueError> {
        let config = HueConfig::new(
            SocketAddr::new(address, port),
            identity.to_vec(),
            key.to_vec(),
        )?;
        if (1..ids.len()).any(|i| ids[..i].contains(&ids[i])) || ids.is_empty() {
            return Err(HueError::Configuration("invalid Hue layout"));
        }
        let layouts = ids
            .chunks(MOST_CHANNELS)
            .map(|ids| HueLayout::new(identifier, ids, sequence));
        Ok(Self {
            layouts: layouts.collect::<Result<_, _>>()?,
            channels: ids.len() * 3,
            inner: Mutex::new(Inner {
                config: Some(config),
                client: None,
                newest: Vec::new(),
                sent_at: None,
                clock,
            }),
            cancel: Cancellation::new(),
            abandoned: AtomicBool::new(false),
            state: AtomicU8::new(NEW),
            send_timeout: duration(send_timeout)?,
            close_timeout: duration(close_timeout)?,
        })
    }

    fn with_cleanup<T>(&self, operation: impl FnOnce() -> T) -> T {
        let _cleanup = CleanupOnExit(self);
        operation()
    }

    fn dispose_if_abandoned(&self) {
        if !self.abandoned.load(Ordering::SeqCst) {
            return;
        }
        match self.inner.try_lock() {
            Ok(mut inner) => inner.dispose(),
            Err(TryLockError::Poisoned(error)) => error.into_inner().dispose(),
            // The call that has it disposes once it has let go.
            Err(TryLockError::WouldBlock) => {}
        }
    }

    fn state(&self) -> u8 {
        self.state.load(Ordering::Acquire)
    }

    /// A compare-exchange loop, as `fetch_update` was: that method is deprecated from
    /// Rust 1.100 and its replacement, `try_update`, is not stable at the crate's 1.94 MSRV.
    fn become_unless_closed(&self, new: u8) -> Result<(), HueError> {
        let mut current = self.state();
        while current != CLOSED {
            match self.state.compare_exchange_weak(
                current,
                new,
                Ordering::AcqRel,
                Ordering::Acquire,
            ) {
                Ok(_) => return Ok(()),
                Err(actual) => current = actual,
            }
        }
        Err(HueError::Closed)
    }

    /// For good: every call that waits stops, and no other begins.
    fn end(&self) {
        self.state.store(CLOSED, Ordering::Release);
        self.cancel.cancel();
    }

    fn deadline(timeout: Duration) -> Result<Instant, HueError> {
        Instant::now()
            .checked_add(timeout)
            .ok_or(HueError::Configuration("invalid deadline"))
    }

    /// Wait for a call of another thread. That it takes too long says nothing about the
    /// session. Without another thread the limit isn't looked at.
    fn lock(&self, limit: &mut Deadline, closing: bool) -> Result<MutexGuard<'_, Inner>, HueError> {
        loop {
            if !closing && self.cancel.cancelled() {
                return Err(HueError::Closed);
            }
            match self.inner.try_lock() {
                Ok(guard) => return Ok(guard),
                Err(TryLockError::Poisoned(_)) => return Err(HueError::Closed),
                Err(TryLockError::WouldBlock) => {
                    let deadline = limit.end(Instant::now);
                    let now = Instant::now();
                    if now >= deadline {
                        return Err(HueError::Timeout);
                    }
                    let until = (now + POLL).min(deadline);
                    if closing {
                        std::thread::sleep(until.saturating_duration_since(Instant::now()));
                    } else {
                        self.cancel.wait(until)?;
                    }
                }
            }
        }
    }

    /// An error ends the session, but not the sender. `close` needs the session that it
    /// interrupted.
    fn finish<T>(&self, inner: &mut Inner, result: Result<T, HueError>) -> Result<T, HueError> {
        if !matches!(result, Ok(_) | Err(HueError::Closed)) {
            inner.client = None;
            self.become_unless_closed(LOST)?;
        }
        result
    }

    /// `look_up` is called during the wait, and an error of it ends that.
    fn connect_before(
        &self,
        deadline: Instant,
        look_up: &mut dyn FnMut() -> Result<(), HueError>,
    ) -> Result<(), HueError> {
        self.with_cleanup(|| {
            let inner = &mut *loop {
                let until = deadline.min(Instant::now() + POLL);
                match self.lock(&mut Deadline::at(until), false) {
                    Err(HueError::Timeout) if Instant::now() < deadline => look_up()?,
                    result => break result?,
                }
            };
            if self.state() == CONNECTED {
                return Ok(());
            }
            let config = inner.config.as_ref().ok_or(HueError::Closed)?;
            let result =
                Client::connect(config, &self.cancel, deadline, look_up).and_then(|client| {
                    inner.client = Some(client);
                    inner.sent_at = None;
                    self.become_unless_closed(CONNECTED)
                });
            self.finish(inner, result)
        })
    }

    fn send_messages(&self, messages: Vec<Vec<u8>>) -> Result<(), HueError> {
        self.with_cleanup(|| {
            let limit = &mut Deadline::of_waiting(self.send_timeout);
            let inner = &mut *self.lock(limit, false)?;
            if self.state() == NEW {
                return Err(HueError::Unconnected);
            }
            inner.newest = messages;
            let result = inner.transmit(limit, &self.cancel);
            self.finish(inner, result)
        })
    }

    /// Read what the bridge has sent, and send the newest frame again if that is due, or
    /// with `again` in any case. While another thread uses the session there is nothing to do.
    fn service_now(&self, again: bool) -> Result<bool, HueError> {
        self.with_cleanup(|| {
            let inner = &mut *match self.inner.try_lock() {
                Ok(inner) => inner,
                Err(_) => return Ok(false),
            };
            if matches!(self.state(), NEW | CLOSED) {
                return Ok(false);
            }
            let result = (|| {
                let client = inner.client.as_mut().ok_or(HueError::Lost)?;
                client.service(Instant::now(), &self.cancel)?;
                if !inner.is_due(again) {
                    return Ok(false);
                }
                let limit = &mut Deadline::of_waiting(self.send_timeout);
                inner.transmit(limit, &self.cancel).and(Ok(true))
            })();
            match self.finish(inner, result) {
                Err(HueError::Closed) => Ok(false),
                result => result,
            }
        })
    }

    /// The bridge may be gone, or another thread may not let go. Then the sender ends
    /// without the dark picture or the goodbye.
    fn close_before(&self, deadline: Instant, blackout: bool) {
        self.with_cleanup(|| {
            self.end();
            let limit = &mut Deadline::at(deadline);
            let Ok(mut inner) = self.lock(limit, true) else {
                self.abandoned.store(true, Ordering::SeqCst);
                return;
            };
            if let Some(client) = &mut inner.client {
                if blackout {
                    for dark in &self.layouts {
                        let _ = client.send(&dark.template, limit, &Cancellation::new());
                    }
                }
                let _ = client.close(deadline);
            }
            inner.dispose();
        });
    }

    fn messages(&self, py: Python<'_>, input: Input, kind: u8) -> PyResult<Vec<Vec<u8>>> {
        let mut channels = encoders::Channels::default();
        channels.snapshot(py, &input, kind, self.channels)?;
        let messages = py.detach(|| -> Result<_, &'static str> {
            let parts = channels.convert()?.chunks(MOST_CHANNELS * 3);
            let messages = self.layouts.iter().zip(parts);
            Ok(messages.map(|(layout, rgb)| layout.pack(rgb)).collect())
        });
        // Release exporter while attached, before any engine/session mutex.
        input.release(py);
        messages.map_err(PyValueError::new_err)
    }

    fn send_input(&self, py: Python<'_>, input: Input, kind: u8) -> PyResult<()> {
        let messages = self.messages(py, input, kind)?;
        py.detach(|| self.send_messages(messages)).map_err(error)
    }
}

#[pymethods]
impl HueEngine {
    #[new]
    #[pyo3(signature=(destination, port, identity, key, identifier, ids, sequence, send_timeout, close_timeout, clock=None))]
    #[allow(clippy::too_many_arguments)]
    fn new(
        destination: IpDestination,
        port: u16,
        identity: &[u8],
        key: &[u8],
        identifier: &[u8],
        ids: &[u8],
        sequence: u8,
        send_timeout: f64,
        close_timeout: f64,
        clock: Option<Py<PyAny>>,
    ) -> PyResult<Self> {
        let address = destination
            .ip()
            .ok_or(HueError::Configuration("numeric IP address required"))
            .map_err(error)?;
        Self::build(
            address,
            port,
            identity,
            key,
            identifier,
            ids,
            sequence,
            send_timeout,
            close_timeout,
            Clock::new(clock.map(python_clock)),
        )
        .map_err(error)
    }

    #[pyo3(signature=(timeout=5.0))]
    fn connect(&self, py: Python<'_>, timeout: f64) -> PyResult<()> {
        if self.connected() {
            return Ok(());
        }
        let deadline = duration(timeout).and_then(Self::deadline).map_err(error)?;
        // Ctrl-C has its effect at once, and not only after the timeout.
        let mut interrupt = None;
        let mut look_up = || {
            Python::attach(|py| py.check_signals()).map_err(|error| {
                interrupt = Some(error);
                HueError::Interrupted
            })
        };
        py.detach(|| self.connect_before(deadline, &mut look_up))
            .map_err(|failed| match failed {
                HueError::Interrupted if interrupt.is_some() => interrupt.take().unwrap(),
                // A bridge may also leave out the alert for a wrong key.
                HueError::Timeout => PyTimeoutError::new_err(
                    "no answer from the bridge: is the area started, and the client_key right?",
                ),
                failed => error(failed),
            })
    }

    /// Send a frame as `Input::common` takes it. False for another: nothing was done.
    fn send_common(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<bool> {
        let Some((input, kind)) = Input::common(frame, self.channels, Some(3)) else {
            return Ok(false);
        };
        self.send_input(py, input, kind).and(Ok(true))
    }

    fn send(&self, py: Python<'_>, frame: &Bound<'_, PyAny>) -> PyResult<()> {
        let input = Input::new(frame)?;
        let kind = input.kind().unwrap_or(2);
        self.send_input(py, input, kind)
    }

    #[pyo3(signature = (now=false))]
    fn service(&self, py: Python<'_>, now: bool) -> PyResult<bool> {
        py.detach(|| self.service_now(now)).map_err(error)
    }

    fn close(&self, py: Python<'_>, blackout: bool) -> PyResult<()> {
        let deadline = Self::deadline(self.close_timeout).map_err(error)?;
        py.detach(|| self.close_before(deadline, blackout));
        Ok(())
    }

    #[getter]
    fn connected(&self) -> bool {
        self.state() == CONNECTED
    }
    #[getter]
    fn closed(&self) -> bool {
        self.state() == CLOSED
    }

    fn _test_hold_lock(&self, py: Python<'_>, gate: &test_gate::TestLockGate) -> PyResult<()> {
        py.detach(|| {
            self.with_cleanup(|| {
                let _inner = self.inner.lock().map_err(|_| "engine lock poisoned")?;
                gate.shared.hold()
            })
        })
        .map_err(PyRuntimeError::new_err)
    }

    /// Whether there is a session, and whether the key is still here.
    fn _test_holds(&self) -> PyResult<(bool, bool)> {
        let inner = self
            .inner
            .try_lock()
            .map_err(|_| PyRuntimeError::new_err("engine is busy"))?;
        Ok((inner.client.is_some(), inner.config.is_some()))
    }

    fn _test_send_after_snapshot(
        &self,
        py: Python<'_>,
        frame: &Bound<'_, PyAny>,
        gate: &test_gate::TestLockGate,
    ) -> PyResult<()> {
        let input = Input::new(frame)?;
        let kind = input.kind().unwrap_or(2);
        let messages = self.messages(py, input, kind)?;
        py.detach(|| gate.shared.hold())
            .map_err(PyRuntimeError::new_err)?;
        py.detach(|| self.send_messages(messages)).map_err(error)
    }
}
#[cfg(test)]
mod binding_tests {
    use super::*;
    use crate::buffer::test_freed_with;
    use bytes::BytesMut;
    use rtc_dtls::{
        cipher_suite::CipherSuiteId,
        config::ConfigBuilder,
        endpoint::{Endpoint, EndpointEvent},
    };
    use rtc_shared::TransportProtocol;
    use std::sync::{Arc, mpsc};
    use std::thread;

    const AREA: &[u8] = b"12345678-1234-1234-1234-123456789abc";

    /// Like none of the bytes that memory has anyway.
    const KEY: [u8; 16] = *b"\x9a only a secret!";

    fn engine(identity: &[u8]) -> HueEngine {
        engine_to(2100, identity)
    }

    fn engine_to(port: u16, identity: &[u8]) -> HueEngine {
        let address = "127.0.0.1".parse().unwrap();
        let clock = Clock::new(None);
        HueEngine::build(
            address,
            port,
            identity,
            &KEY,
            AREA,
            &[7],
            0,
            0.2,
            0.2,
            clock,
        )
        .unwrap()
    }

    /// Whether the engine has its settings with the key, and what state it is in.
    fn holds_key(engine: &HueEngine) -> (bool, u8) {
        let inner = engine.inner.lock().unwrap_or_else(|e| e.into_inner());
        assert!(inner.client.is_none());
        (inner.config.is_some(), engine.state())
    }

    #[test]
    fn layout_matches_literal_and_preserves_uppercase() {
        let identifier = *b"12345678-1234-1234-1234-123456789ABC";
        let layout = HueLayout::new(&identifier, &[7], 254).unwrap();
        let mut expected = b"HueStream\x02\0\xfe\0\0\0\0".to_vec();
        expected.extend_from_slice(&identifier);
        expected.extend_from_slice(&[7, 1, 1, 2, 2, 255, 255]);
        assert_eq!(layout.pack(&[1, 2, 255]), expected);
        assert!(HueLayout::new(&identifier, &[], 0).is_err());
        assert!(HueLayout::new(&identifier, &[7, 7], 0).is_err());
        let ids: Vec<u8> = (0..21).collect();
        assert!(HueLayout::new(&identifier, &ids[..20], 0).is_ok());
        assert!(HueLayout::new(&identifier, &ids, 0).is_err());
    }

    #[test]
    fn a_new_sender_has_no_session_and_times_have_a_limit() {
        assert_eq!(holds_key(&engine(b"id")), (true, NEW));
        assert!(duration(1e308).is_err());
        assert!(duration(-1.0).is_err());
        assert!(duration(f64::NAN).is_err());
    }
    #[test]
    fn embedded_nul_identity_authenticates_with_rust_only_peer() {
        let engine = engine(b"id\0opaque");
        let config = engine.inner.lock().unwrap().config.take().unwrap();
        let observed = Arc::new(Mutex::new(Vec::new()));
        let peer_observed = Arc::clone(&observed);
        let server_config = ConfigBuilder::default()
            .with_crypto_provider(Arc::new(rtc_crypto::providers::RingProvider::new()))
            .with_cipher_suites(vec![CipherSuiteId::Tls_Psk_With_Aes_128_Gcm_Sha256])
            .with_psk(Some(Arc::new(move |identity| {
                *peer_observed.lock().unwrap() = identity.to_vec();
                Ok(KEY.to_vec())
            })))
            .build(false, None)
            .unwrap();
        let local = "127.0.0.1:3100".parse().unwrap();
        let mut client = session::Session::new(&config, local).unwrap();
        let mut peer = Endpoint::new(
            config.peer,
            TransportProtocol::UDP,
            Some(Arc::new(server_config)),
        );
        client.start(Instant::now()).unwrap();
        let deadline = Instant::now() + Duration::from_secs(2);
        let mut server_complete = false;
        for _ in 0..64 {
            assert!(
                Instant::now() < deadline,
                "Rust-only handshake exceeded watchdog"
            );
            while let Some(packet) = client.poll_transmit() {
                for event in peer
                    .read(
                        Instant::now(),
                        local,
                        None,
                        BytesMut::from(packet.as_slice()),
                    )
                    .unwrap()
                {
                    server_complete |= matches!(event, EndpointEvent::HandshakeComplete);
                }
            }
            while let Some(packet) = peer.poll_transmit() {
                client
                    .read(Instant::now(), packet.message.to_vec())
                    .unwrap();
            }
            if client.connected() && server_complete {
                break;
            }
        }
        assert!(client.connected() && server_complete);
        assert_eq!(&*observed.lock().unwrap(), b"id\0opaque");
        client
            .write(Instant::now(), b"owned opaque identity")
            .unwrap();
        let packet = client.poll_transmit().unwrap();
        let events = peer
            .read(
                Instant::now(),
                local,
                None,
                BytesMut::from(packet.as_slice()),
            )
            .unwrap();
        assert!(events.into_iter().any(|event| matches!(event,
            EndpointEvent::ApplicationData(data) if data.as_ref() == b"owned opaque identity")));
        // The longest message fits in one datagram of any network.
        let layout = HueLayout::new(
            b"12345678-1234-1234-1234-123456789abc",
            &(236..=255).collect::<Vec<u8>>(),
            0,
        )
        .unwrap();
        let payload = layout.pack(&[1, 2, 3].repeat(20));
        assert_eq!(payload.len(), 192);
        assert_eq!(
            &payload[..52],
            b"HueStream\x02\0\0\0\0\0\0"
                .iter()
                .chain(b"12345678-1234-1234-1234-123456789abc")
                .copied()
                .collect::<Vec<_>>()
        );
        assert_eq!(&payload[52..59], &[236, 1, 1, 2, 2, 3, 3]);
        assert_eq!(&payload[185..], &[255, 1, 1, 2, 2, 3, 3]);
        client.write(Instant::now(), &payload).unwrap();
        let packet = client.poll_transmit().unwrap();
        assert_eq!(packet.len(), 229);
        let events = peer
            .read(
                Instant::now(),
                local,
                None,
                BytesMut::from(packet.as_slice()),
            )
            .unwrap();
        assert!(events.into_iter().any(|event| matches!(event,
            EndpointEvent::ApplicationData(data) if data.as_ref() == payload)));
        // The peer's close_notify ends the session: the read fails and the
        // client stops reporting itself connected.
        peer.close(Instant::now()).unwrap();
        let close_notify = peer.poll_transmit().unwrap();
        assert!(
            client
                .read(Instant::now(), close_notify.message.to_vec())
                .is_err()
        );
        assert!(!client.connected());
    }

    #[test]
    fn nothing_opens_a_closed_sender_again() {
        let engine = engine(b"id");
        engine.end();
        for state in [CONNECTED, LOST] {
            assert!(engine.become_unless_closed(state).is_err());
        }
        let deadline = Instant::now() + Duration::from_secs(1);
        assert!(matches!(
            engine.connect_before(deadline, &mut || Ok(())),
            Err(HueError::Closed)
        ));
        assert_eq!(engine.state(), CLOSED);
    }

    #[test]
    fn a_call_that_waits_ends_with_close_and_close_goes_on_waiting() {
        let engine = Arc::new(engine(b"id"));
        let held = engine.inner.lock().unwrap();
        let worker_engine = Arc::clone(&engine);
        let (started_tx, started_rx) = mpsc::channel();
        let (result_tx, result_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            started_tx.send(()).unwrap();
            let limit = &mut Deadline::of_waiting(Duration::from_secs(5));
            let result = worker_engine.lock(limit, false);
            result_tx
                .send(matches!(result, Err(HueError::Closed)))
                .unwrap();
        });
        started_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        engine.cancel.cancel();
        let outcome = result_rx.recv_timeout(Duration::from_millis(200));
        drop(held);
        worker.join().unwrap();
        assert!(outcome.unwrap(), "lock waiter ignored cancellation");
        assert!(
            engine
                .lock(&mut Deadline::of_waiting(Duration::ZERO), true)
                .is_ok()
        );
    }

    #[test]
    fn a_wait_that_was_too_long_ends_nothing() {
        let engine = engine(b"id");
        let held = engine.inner.lock().unwrap();
        let started = Instant::now();
        let result = engine.send_messages(vec![vec![0; 59]]);
        assert!(matches!(result, Err(HueError::Timeout)));
        assert!(started.elapsed() >= engine.send_timeout);
        drop(held);
        assert_eq!(holds_key(&engine), (true, NEW));
        assert!(!engine.cancel.cancelled());
    }

    #[test]
    fn a_lost_session_leaves_the_key_and_the_newest_frame_for_the_next_one() {
        let engine = engine(b"id");
        engine.state.store(CONNECTED, Ordering::Release);
        for message in [vec![1; 59], vec![2; 59]] {
            let result = engine.send_messages(vec![message]);
            assert!(matches!(result, Err(HueError::Lost)));
            assert_eq!(holds_key(&engine), (true, LOST));
        }
        assert!(matches!(engine.service_now(false), Err(HueError::Lost)));
        assert_eq!(engine.inner.lock().unwrap().newest, [[2; 59]]);
    }

    #[test]
    fn a_call_that_outlasts_close_disposes_when_it_ends() {
        let engine = Arc::new(engine(b"id"));
        let owner = Arc::clone(&engine);
        let (entered_tx, entered_rx) = mpsc::channel();
        let (release_tx, release_rx) = mpsc::channel();
        let worker = thread::spawn(move || {
            owner.with_cleanup(|| {
                let _inner = owner.inner.lock().unwrap();
                entered_tx.send(()).unwrap();
                release_rx.recv_timeout(Duration::from_secs(2)).unwrap();
            });
        });
        entered_rx.recv_timeout(Duration::from_secs(1)).unwrap();
        engine.close_before(Instant::now() + Duration::from_millis(30), true);
        assert!(engine.closed());
        release_tx.send(()).unwrap();
        worker.join().unwrap();
        assert_eq!(holds_key(&engine), (false, CLOSED));
    }

    #[test]
    fn a_close_without_time_still_drops_the_key() {
        let engine = engine(b"id");
        engine.close_before(Instant::now(), false);
        assert_eq!(holds_key(&engine), (false, CLOSED));
    }

    /// A bridge for one session. It answers until its socket hears nothing for a second.
    fn bridge() -> (u16, thread::JoinHandle<()>) {
        let socket = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
        socket
            .set_read_timeout(Some(Duration::from_secs(1)))
            .unwrap();
        let here = socket.local_addr().unwrap();
        let settings = ConfigBuilder::default()
            .with_crypto_provider(Arc::new(rtc_crypto::providers::RingProvider::new()))
            .with_cipher_suites(vec![CipherSuiteId::Tls_Psk_With_Aes_128_Gcm_Sha256])
            .with_psk(Some(Arc::new(|_| Ok(KEY.to_vec()))))
            .build(false, None)
            .unwrap();
        let answer = move || {
            let mut endpoint =
                Endpoint::new(here, TransportProtocol::UDP, Some(Arc::new(settings)));
            let mut buffer = [0; 2048];
            while let Ok((size, sender)) = socket.recv_from(&mut buffer) {
                let packet = BytesMut::from(&buffer[..size]);
                let _ = endpoint.read(Instant::now(), sender, None, packet);
                while let Some(packet) = endpoint.poll_transmit() {
                    let _ = socket.send_to(&packet.message, sender);
                }
            }
        };
        (here.port(), thread::spawn(answer))
    }

    /// It looks at the blocks themselves. To search the memory afterwards would find the
    /// copy of rtc-dtls too, and miss one of ours if the allocator wrote over it.
    #[test]
    fn close_overwrites_our_copies_of_the_key() {
        let close = |engine: &HueEngine| {
            let in_a_second = Instant::now() + Duration::from_secs(1);
            test_freed_with(KEY, || engine.close_before(in_a_second, true))
        };
        let without_session = engine(b"id");
        assert_eq!(close(&without_session), 0);
        assert_eq!(holds_key(&without_session), (false, CLOSED));

        let (port, bridge) = bridge();
        let with_session = engine_to(port, b"id");
        let deadline = Instant::now() + Duration::from_secs(10);
        with_session
            .connect_before(deadline, &mut || Ok(()))
            .unwrap();
        assert_eq!(with_session.state(), CONNECTED);
        assert_eq!(close(&with_session), 0);
        assert_eq!(holds_key(&with_session), (false, CLOSED));
        bridge.join().unwrap();
    }

    #[test]
    fn a_panic_ends_the_sender_and_drops_the_key() {
        let engine = engine(b"id");
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            engine.with_cleanup(|| {
                let _inner = engine.inner.lock().unwrap();
                panic!("a panic on purpose");
            });
        }));
        assert!(result.is_err());
        assert!(engine.cancel.cancelled());
        assert_eq!(holds_key(&engine), (false, CLOSED));
    }
}

#[cfg(fuzzing)]
#[path = "../../fuzz/python/hue.rs"]
pub mod fuzz;
