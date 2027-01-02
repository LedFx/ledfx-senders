use super::*;
use crate::transport::{Datagram, Deadline};
use std::{collections::VecDeque, hint::black_box, io};

const SERIAL: Serial = [0xd0, 0x73, 0xd5, 1, 2, 3];
const SOURCE_ID: u32 = 0x1234_5678;

fn packets(shape: Shape, leds: usize) -> Result<Packets, &'static str> {
    let sources = (0..leds).map(Some).collect();
    Packets::new(SERIAL, SOURCE_ID, shape, leds, sources)
}

/// Accepts every frame, and has the answers a test puts into it.
#[derive(Default)]
struct Light {
    answers: VecDeque<Vec<u8>>,
    sent: Vec<Vec<u8>>,
    is_gone: bool,
}
impl DatagramTransport for Light {
    fn send_batch(&mut self, packets: &[Datagram<'_>], _: &mut Deadline) -> io::Result<usize> {
        if self.is_gone {
            return Err(io::ErrorKind::ConnectionRefused.into());
        }
        self.sent.extend(packets.iter().map(|p| p.bytes.to_vec()));
        Ok(packets.len())
    }
    fn receive(&mut self, each: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        self.answers.drain(..).for_each(|answer| each(&answer));
        Ok(())
    }
    fn close(&mut self) {}
}

fn state(shape: Shape, leds: usize) -> State<Light> {
    let mut state = State {
        packets: packets(shape, leds).unwrap(),
        in_flight: InFlight {
            source: SOURCE_ID.to_le_bytes(),
            frames: Vec::new(),
        },
        next_sequence: 0,
        channels: Channels::default(),
        newest: Vec::new(),
        waiting: false,
        output: Output::new(Light::default(), "127.0.0.1:56700".parse().unwrap()),
        clock: Clock::new(None),
    };
    state.channels.test_bytes(vec![0; leds * 3]);
    state
}

fn answer(message_type: u16, source: u32, sequence: u8) -> Vec<u8> {
    let mut answer = header(SERIAL, source, message_type);
    answer[SEQUENCE] = sequence;
    answer
}

#[test]
fn a_light_that_is_behind_gets_no_frame_until_it_answers() {
    let mut state = state(Shape::Strip, 100);
    let now = Instant::now();
    assert!(state.send(now).unwrap());
    assert!(state.send(now).unwrap());
    assert!(!state.send(now).unwrap());
    // Two packets a frame, and none for the dropped one.
    assert_eq!(state.output.transport.sent.len(), 4);
    assert_eq!(state.next_sequence, 4);

    // The first packet of each frame asks for an answer: 0 and 2.
    for wrong in [
        answer(ACKNOWLEDGEMENT, SOURCE_ID, 1),
        answer(ACKNOWLEDGEMENT, SOURCE_ID + 1, 0),
        answer(107, SOURCE_ID, 0),
        answer(ACKNOWLEDGEMENT, SOURCE_ID, 0)[..35].to_vec(),
        Vec::new(),
    ] {
        state.output.transport.answers.push_back(wrong);
        assert!(!state.send(now).unwrap());
    }
    let right = answer(ACKNOWLEDGEMENT, SOURCE_ID, 0);
    state.output.transport.answers.push_back(right);
    assert!(state.send(now).unwrap());
    assert!(!state.send(now).unwrap());
}

#[test]
fn the_newest_dropped_frame_goes_out_once_the_light_has_answered() {
    let mut state = state(Shape::Strip, 1);
    let now = Instant::now();
    for level in 1..=4 {
        state.channels.test_bytes(vec![level; 3]);
        assert_eq!(state.send(now).unwrap(), level <= 2);
    }
    assert!(!state.service(now, false).unwrap());
    let right = answer(ACKNOWLEDGEMENT, SOURCE_ID, 0);
    state.output.transport.answers.push_back(right);
    assert!(state.service(now, false).unwrap());
    let last = state.output.transport.sent.last().unwrap();
    assert!(last[state.packets.colors_at..].starts_with(&color([4; 3])));
    // Nothing waits any more, also not after a whole second.
    assert!(!state.service(now + Duration::from_secs(9), false).unwrap());
    assert_eq!(state.output.transport.sent.len(), 3);
}

#[test]
fn a_light_that_is_back_need_not_answer_for_the_frames_before() {
    let mut state = state(Shape::Strip, 1);
    let now = Instant::now();
    assert!(state.send(now).unwrap());
    state.output.transport.is_gone = true;
    assert!(state.send(now).is_err());
    state.output.transport.is_gone = false;
    assert!(state.send(now).unwrap());
    assert!(state.send(now).unwrap());
    assert!(!state.send(now).unwrap());
}

#[test]
fn a_light_that_never_answers_gets_two_frames_a_second() {
    let mut state = state(Shape::Strip, 1);
    let start = Instant::now();
    let sent = (0..300)
        .filter(|tick| {
            state
                .send(start + Duration::from_millis(tick * 10))
                .unwrap()
        })
        .count();
    assert_eq!(sent, 6);
}

#[test]
fn the_numbers_start_again_after_255() {
    let mut state = state(Shape::Strip, 100);
    state.next_sequence = 255;
    let now = Instant::now();
    assert!(state.send(now).unwrap());
    let numbers: Vec<u8> = state
        .output
        .transport
        .sent
        .iter()
        .map(|p| p[SEQUENCE])
        .collect();
    assert_eq!(numbers, [255, 0]);
    // One still waiting under the same number is replaced, not counted twice.
    state.in_flight.add(255, now);
    assert_eq!(state.in_flight.frames.len(), 1);
}

#[test]
fn each_shape_has_its_limits() {
    let tiles = |width, height| Shape::Tiles { width, height };
    assert_eq!(packets(Shape::Strip, 65535).unwrap().bytes.len(), 800);
    assert!(packets(Shape::Strip, 65536).is_err());
    assert!(packets(Shape::Strip, 0).is_err());
    assert_eq!(packets(tiles(8, 8), 64 * 255).unwrap().bytes.len(), 255);
    assert!(packets(tiles(8, 8), 64 * 256).is_err());
    assert!(packets(tiles(8, 8), 65).is_err());
    assert!(packets(tiles(0, 8), 64).is_err());
    assert!(packets(tiles(8, 0), 64).is_err());
    assert!(packets(tiles(65, 1), 65).is_err());
    // 64 columns, 255 rows: a message a row, and the copy.
    assert_eq!(packets(tiles(64, 255), 64 * 255).unwrap().bytes.len(), 256);
}

#[test]
#[ignore = "manual packing measurement; no CI timing threshold"]
fn benchmark_fill() {
    let (tile, ceiling) = ((8, 8), (16, 8));
    for (name, size, leds) in [
        ("strip", None, 82),
        ("tiles", Some(tile), 320),
        ("ceiling", Some(ceiling), 128),
    ] {
        let shape = size.map_or(Shape::Strip, |(width, height)| Shape::Tiles {
            width,
            height,
        });
        let mut packets = packets(shape, leds).unwrap();
        let frame: Vec<u8> = (0..leds * 3).map(|i| (i * 89) as u8).collect();
        for trial in 0..5 {
            let loops = 20_000;
            let begin = Instant::now();
            for _ in 0..loops {
                packets.fill(black_box(&frame));
                black_box(&packets.bytes);
            }
            let ns = begin.elapsed().as_nanos() / loops;
            println!("lifx-fill {name} leds={leds} trial={trial} ns={ns}");
        }
    }
}
