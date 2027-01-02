//! What a LIFX, Yeelight or WiZ light answers, or anybody else who can write to our port.
#![no_main]
use arbitrary::Arbitrary;
use led_protocols::fuzz::{Call, lifx, wiz, yeelight};
use libfuzzer_sys::fuzz_target;

/// An answer in the form of its protocol with something wrong in it, or just bytes.
#[derive(Arbitrary, Debug)]
enum Answer {
    Bytes(Vec<u8>),
    Lifx {
        sequence: u8,
        message: u8,
        cut: u8,
    },
    Yeelight {
        space: u8,
        digits: [u8; 32],
        cut: u8,
        tail: Vec<u8>,
    },
    Wiz {
        code: i32,
        space: u8,
        tail: Vec<u8>,
    },
}
impl Answer {
    fn bytes(&self, source: u32) -> Vec<u8> {
        let spaces = |n: u8| " ".repeat(usize::from(n % 4));
        let keep = |mut bytes: Vec<u8>, cut: u8| {
            bytes.truncate(bytes.len().saturating_sub(usize::from(cut)));
            bytes
        };
        match self {
            Self::Bytes(bytes) => bytes.clone(),
            Self::Lifx {
                sequence,
                message,
                cut,
            } => {
                let mut bytes = vec![0; 40];
                bytes[4..8].copy_from_slice(&source.to_le_bytes());
                bytes[23] = *sequence;
                bytes[32] = if message % 4 == 0 { *message } else { 45 };
                keep(bytes, *cut)
            }
            Self::Yeelight {
                space,
                digits,
                cut,
                tail,
            } => {
                let space = spaces(*space);
                let mut bytes = format!(
                    "{{\"method\":\"udp_sess_token\",\"params\":{{\"token\"{space}:{space}\""
                )
                .into_bytes();
                // Mostly hexadecimal digits.
                bytes.extend(digits.iter().map(|d| match d {
                    0..=239 => b"0123456789abcdefABCDEF"[usize::from(d % 22)],
                    other => *other,
                }));
                bytes.extend_from_slice(b"\"}}");
                let mut bytes = keep(bytes, *cut);
                bytes.extend_from_slice(tail);
                bytes
            }
            Self::Wiz { code, space, tail } => {
                let space = spaces(*space);
                let mut bytes = format!("{{\"error\":{{\"code\":{space}{code}").into_bytes();
                bytes.extend_from_slice(tail);
                bytes
            }
        }
    }
}

#[derive(Arbitrary, Debug)]
struct Step {
    answers: Vec<Answer>,
    color: [u8; 6],
    call: u8,
    pause: u16,
}
impl Step {
    /// For a LIFX or WiZ light.
    fn call<const N: usize>(&self, color: [u8; N]) -> Call<N> {
        match self.call % 8 {
            2 => Call::Service { now: false },
            6 => Call::Service { now: true },
            _ => Call::Send(color),
        }
    }
}

#[derive(Arbitrary, Debug)]
struct Input {
    light: u8,
    source: u32,
    key: Option<[u8; 16]>,
    steps: Vec<Step>,
}

fuzz_target!(|input: Input| {
    let answers = |step: &Step| -> Vec<Vec<u8>> {
        step.answers.iter().map(|a| a.bytes(input.source)).collect()
    };
    let three = |color: [u8; 6]| [color[0], color[1], color[2]];
    let steps = input.steps.iter();
    match input.light % 3 {
        0 => {
            let steps: Vec<_> = steps
                .map(|s| (answers(s), s.call(s.color), s.pause))
                .collect();
            lifx::run(input.source, &steps);
        }
        1 => {
            let steps: Vec<_> = steps
                .map(|s| {
                    let call = match s.call % 8 {
                        1 => yeelight::Call::Connect,
                        2 => yeelight::Call::Service {
                            now: s.call & 8 != 0,
                        },
                        4 => yeelight::Call::Connected,
                        _ => yeelight::Call::Send(three(s.color)),
                    };
                    (answers(s), call, s.pause)
                })
                .collect();
            yeelight::run(input.light / 3, &steps);
        }
        _ => {
            let steps: Vec<_> = steps
                .map(|s| (answers(s), s.call(three(s.color)), s.pause))
                .collect();
            wiz::run(input.key, &steps);
        }
    }
});
