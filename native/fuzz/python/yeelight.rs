//! A Yeelight lamp that answers anything, against a plain search for its token. Once it has a
//! session it gets each frame that `service` was asked for.
use super::*;
use crate::fuzz::Light as Lamp;

/// The 32 digits after the first `"token"`, a colon and a quote, one byte at a time.
fn token(answer: &[u8]) -> Option<Vec<u8>> {
    let key = b"\"token\"";
    let mut at = (0..answer.len()).find(|&i| answer[i..].starts_with(key))? + key.len();
    for mark in [b':', b'"'] {
        while answer.get(at)?.is_ascii_whitespace() {
            at += 1;
        }
        if answer[at] != mark {
            return None;
        }
        at += 1;
    }
    let digits: Vec<u8> = (at..at + 32)
        .map_while(|i| answer.get(i).copied())
        .collect();
    (digits.len() == 32
        && digits
            .iter()
            .all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f' | b'A'..=b'F'))
        && answer.get(at + 32) == Some(&b'"'))
    .then_some(digits)
}

fn contains(answer: &[u8], text: &[u8]) -> bool {
    (0..answer.len()).any(|i| answer[i..].starts_with(text))
}

/// What a step calls.
pub enum Call {
    Send([u8; 3]),
    Service { now: bool },
    Connect,
    Connected,
}

/// Each step: what the lamp answers before a call, the call, and milliseconds since the last
/// one.
pub fn run(method: u8, steps: &[(Vec<Vec<u8>>, Call, u16)]) {
    let method = [Method::Scene, Method::BackScene, Method::BackRgb][usize::from(method % 3)];
    let output = Output::new(Lamp::default(), "127.0.0.1:55444".parse().unwrap());
    let mut state = State::new(method, output);
    let (mut expected, mut asked, mut now) = (None, false, 0.0);
    // Whether the newest frame has to go out again, and when the last message did.
    let (mut has_frame, mut again, mut last) = (false, false, f64::NEG_INFINITY);
    for (answers, call, pause) in steps {
        now += f64::from(*pause) / 1000.0;
        state.output.transport.answers = answers.iter().cloned().collect();
        let before = state.output.transport.got.len();
        let (shown, open) = match call {
            Call::Send(color) => {
                has_frame = true;
                state.channels.test_bytes(color.to_vec());
                (state.send(now).unwrap(), false)
            }
            Call::Service { now: at_once } => {
                again |= *at_once;
                (state.service(now, *at_once).unwrap(), false)
            }
            Call::Connect => (false, state.connect(now).unwrap()),
            Call::Connected => (false, state.connected(now)),
        };
        // Each of them reads the answers first.
        for answer in answers {
            if asked
                && contains(answer, b"\"udp_sess_token\"")
                && let Some(token) = token(answer)
            {
                expected = Some(token);
                asked = false;
            }
        }
        assert_eq!(state.token.map(|t| t.to_vec()), expected);
        assert!(!open || expected.is_some());
        let sent = &state.output.transport.got[before..];
        assert!(!shown || !sent.is_empty());
        // By then no message before it is in the way.
        let is_free = expected.is_some() && now - last >= 1.0;
        if matches!(call, Call::Send(_) | Call::Service { .. }) && has_frame && again && is_free {
            assert!(shown, "the frame that was asked for again waits");
        }
        again &= !shown;
        if !sent.is_empty() {
            last = now;
        }
        for message in sent {
            assert!(message.ends_with(b"}\r\n"));
            if contains(message, b"\"udp_sess_new\"") {
                assert!(matches!(call, Call::Connect) && !open);
                asked = true;
                continue;
            }
            let token = expected
                .as_ref()
                .expect("nothing else goes out without a session");
            assert!(contains(message, token));
        }
    }
    let before = state.output.transport.got.len();
    state.close(true);
    let last = state.output.transport.got[before..].last();
    assert_eq!(last.is_some(), expected.is_some());
    assert!(last.is_none_or(|message| contains(message, b"set_power\",\"params\":[\"off\"")));
}
