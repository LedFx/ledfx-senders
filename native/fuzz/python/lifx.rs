//! A LIFX light that answers anything, against a model of the frames in flight.
use super::*;
use crate::fuzz::{Call, Light};

/// Each step: what the light answers before a call, the call, and milliseconds since the last
/// one.
pub fn run(source: u32, steps: &[(Vec<Vec<u8>>, Call<6>, u16)]) {
    let sources = vec![Some(1), None, Some(0)];
    let packets = Packets::new([7; 6], source, Shape::Strip, 2, sources).unwrap();
    let mut state = State {
        packets,
        in_flight: InFlight {
            source: source.to_le_bytes(),
            frames: Vec::new(),
        },
        next_sequence: 0,
        channels: Channels::default(),
        newest: Vec::new(),
        waiting: false,
        output: Output::new(Light::default(), "127.0.0.1:56700".parse().unwrap()),
        clock: Clock::new(None),
    };
    let start = Instant::now();
    let (mut now, mut sequence) = (0_u64, 0_u8);
    // The model: the number of each frame that waits for its answer and when it went out, the
    // newest frame, whether it has to go out, and the answers that nobody has read.
    let mut in_flight: Vec<(u8, u64)> = Vec::new();
    let (mut newest, mut waits) = ([0; 6], false);
    let mut has_frame = false;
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
        let (sent, patience) = match call {
            Call::Send(frame) => {
                (newest, waits, has_frame) = (*frame, true, true);
                state.channels.test_bytes(frame.to_vec());
                (state.send(time).unwrap(), 1000)
            }
            Call::Service { now } => {
                waits |= *now && has_frame;
                (state.service(time, *now).unwrap(), 800)
            }
        };
        if !waits {
            assert!(!sent, "nothing waits");
            continue;
        }

        for answer in unread.drain(..) {
            let field = |at: usize, n: usize| answer.get(at..at + n);
            if field(0, 36).is_some()
                && field(32, 2) == Some(&[45, 0])
                && field(4, 4) == Some(&source.to_le_bytes())
            {
                in_flight.retain(|(number, _)| Some(&[*number][..]) != field(23, 1));
            }
        }
        in_flight.retain(|(_, at)| now - at <= patience);
        assert_eq!(
            sent,
            in_flight.len() < 2,
            "paced as the acknowledgements say"
        );
        if sent {
            in_flight.retain(|(number, _)| *number != sequence);
            in_flight.push((sequence, now));
            sequence = sequence.wrapping_add(1);
            waits = false;
            // The light's first LED shows the second one of the frame.
            let packet = state.output.transport.got.last().unwrap();
            let shown = color([newest[3], newest[4], newest[5]]);
            assert_eq!(packet[44..52], shown, "the newest frame goes out");
        }
    }
    state.close(true);
    let got = &state.output.transport.got;
    for packet in got {
        assert_eq!(packet.len(), 36 + 8 + 82 * 8);
    }
    let dark = got.last().unwrap()[44..].as_chunks::<8>().0;
    assert!(dark.iter().all(|led| *led == color([0; 3])));
}
