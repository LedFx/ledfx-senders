//! A WiZ lamp that answers anything, against a plain search for its error and a model of when
//! it is told a picture.
use super::*;
use crate::fuzz::{Call, Light};

/// The number after the first `"code":` that follows the first `"error"`.
fn code(answer: &[u8]) -> Option<i32> {
    let text = String::from_utf8(answer.to_vec()).ok()?;
    let error = text.find("\"error\"")? + 7;
    let code = error + text[error..].find("\"code\":")? + 7;
    let mut digits = String::new();
    for letter in text[code..].trim_start().chars() {
        if !(letter == '-' || letter.is_ascii_digit()) {
            break;
        }
        digits.push(letter);
    }
    digits.parse().ok()
}

/// Each step: what the lamp answers before a call, the call, and milliseconds since the last
/// one.
pub fn run(key: Option<[u8; 16]>, steps: &[(Vec<Vec<u8>>, Call<3>, u16)]) {
    let mut state = State {
        layout: Layout::new(None, FIRST_CUSTOM_SCENE, 10, false).unwrap(),
        key: key.map(|key| hmac::Key::new(hmac::HMAC_SHA256, &key)),
        pace: Pace {
            interval: Duration::from_millis(50),
            sent_and_due: None,
        },
        sent: Vec::new(),
        next: Vec::new(),
        waiting: false,
        again: false,
        request: Vec::new(),
        refusal: None,
        channels: Channels::default(),
        output: Output::new(Light::default(), "127.0.0.1:38899".parse().unwrap()),
        clock: Clock::new(None),
    };
    let start = Instant::now();
    let (mut now, mut expected) = (0, None);
    // The model: the newest picture, the one that the lamp was told last and when, and
    // whether `service` was asked for it since.
    let mut newest: Option<Vec<u8>> = None;
    let mut told: Option<(Vec<u8>, u64)> = None;
    let mut asked = false;
    let mut unread: Vec<Vec<u8>> = Vec::new();
    for (answers, call, pause) in steps {
        now += u64::from(*pause);
        let time = start + Duration::from_millis(now);
        state
            .output
            .transport
            .answers
            .extend(answers.iter().cloned());
        unread.extend(answers.iter().cloned());
        let before = state.output.transport.got.len();
        let (sent, refresh) = match call {
            Call::Send(color) => {
                let mut picture = Vec::new();
                state.layout.write(color, &mut picture);
                newest = Some(picture);
                state.channels.test_bytes(color.to_vec());
                (state.send(time, now).unwrap(), 1000)
            }
            Call::Service { now: again } => {
                asked |= *again && newest.is_some();
                (state.service(time, now, *again).unwrap(), 800)
            }
        };
        assert_eq!(state.output.transport.got.len() - before, usize::from(sent));
        // Before the first frame nobody reads them.
        let Some(picture) = &newest else {
            assert!(!sent, "there is nothing to send");
            continue;
        };
        if let Some((last, at)) = &told {
            let is_due = asked || last != picture;
            let wait = if is_due { 50 } else { refresh };
            assert!(sent || now - at < wait, "a picture that is due waits");
            assert!(is_due || !sent || now - at >= wait, "a repeat too early");
        } else {
            assert!(sent, "the first picture waits");
        }
        if sent {
            let request = state.output.transport.got.last().unwrap();
            let has_it = request.windows(picture.len()).any(|part| part == picture);
            assert!(has_it, "the newest picture goes out");
            told = Some((picture.clone(), now));
            asked = false;
        }
        if let Some(answer) = unread.drain(..).next_back() {
            expected = code(&answer);
        }
        assert_eq!(state.refusal, expected);
    }
    state.close(true, now);
    for request in &state.output.transport.got {
        assert!(request.starts_with(b"{") && request.ends_with(b"}"));
    }
    let last = String::from_utf8(state.output.transport.got.pop().unwrap()).unwrap();
    assert!(last.contains("\"state\":false"));
}
