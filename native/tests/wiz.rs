use super::*;
use crate::transport::{Datagram, Deadline};
use std::{collections::VecDeque, hint::black_box, io};

/// Of pywizlight's tests, with the signature it expects.
const KEY: Key = [
    0x00, 0x11, 0x22, 0x33, 0x44, 0x55, 0x66, 0x77, 0x88, 0x99, 0xaa, 0xbb, 0xcc, 0xdd, 0xee, 0xff,
];

/// Takes every request, and has the answers a test puts into it.
#[derive(Default)]
struct Lamp {
    answers: VecDeque<&'static str>,
    sent: Vec<String>,
    is_gone: bool,
}
impl DatagramTransport for Lamp {
    fn send_batch(&mut self, packets: &[Datagram<'_>], _: &mut Deadline) -> io::Result<usize> {
        if self.is_gone {
            return Err(io::ErrorKind::ConnectionRefused.into());
        }
        self.sent.extend(
            packets
                .iter()
                .map(|p| String::from_utf8(p.bytes.to_vec()).unwrap()),
        );
        Ok(packets.len())
    }
    fn receive(&mut self, each: &mut dyn FnMut(&[u8])) -> io::Result<()> {
        self.answers
            .drain(..)
            .for_each(|answer| each(answer.as_bytes()));
        Ok(())
    }
    fn close(&mut self) {}
}

fn state(frames_per_second: u32) -> State<Lamp> {
    let mut state = State {
        layout: Layout::new(None, 258, 10, false).unwrap(),
        key: None,
        pace: Pace {
            interval: Duration::from_secs(1) / frames_per_second,
            sent_and_due: None,
        },
        sent: Vec::new(),
        next: Vec::new(),
        waiting: false,
        again: false,
        request: Vec::new(),
        refusal: None,
        channels: Channels::default(),
        output: Output::new(Lamp::default(), "127.0.0.1:38899".parse().unwrap()),
        clock: Clock::new(None),
    };
    state.channels.test_bytes(vec![0; 3]);
    state
}

/// How many of the frames go out that come at `calls_per_second` for 10 seconds.
fn sent_in_ten_seconds(pace: u32, calls_per_second: u32, is_still: bool) -> usize {
    let mut state = state(pace);
    let start = Instant::now();
    (0..calls_per_second * 10)
        .filter(|call| {
            let level = if is_still { 7 } else { (call % 251) as u8 + 1 };
            state.channels.test_bytes(vec![level, 0, 0]);
            let now = start + Duration::from_secs(1) * *call / calls_per_second;
            state.send(now, 0).unwrap()
        })
        .count()
}

#[test]
fn frames_go_out_at_the_pace_whatever_the_caller_does() {
    for (pace, calls, sent) in [
        (20, 60, 200),
        (20, 30, 200),
        (20, 20, 200),
        (20, 10, 100),
        (30, 1000, 300),
        (1, 60, 10),
    ] {
        let counted = sent_in_ten_seconds(pace, calls, false);
        assert!(
            counted.abs_diff(sent) <= 1,
            "{counted} of {calls} a second at {pace}"
        );
    }
}

#[test]
fn a_picture_that_stays_goes_out_once_a_second() {
    assert_eq!(sent_in_ten_seconds(20, 60, true), 10);
    assert_eq!(sent_in_ten_seconds(1, 60, true), 10);
}

#[test]
fn a_frame_that_came_too_soon_is_not_taken_for_the_one_that_was_sent() {
    let mut state = state(10);
    let start = Instant::now();
    let after = |ms| start + Duration::from_millis(ms);
    state.channels.test_bytes(vec![9, 0, 0]);
    assert!(state.send(start, 0).unwrap());
    state.channels.test_bytes(vec![8, 0, 0]);
    assert!(!state.send(after(50), 0).unwrap());
    assert!(state.send(after(100), 0).unwrap());
    assert!(!state.send(after(200), 0).unwrap());
}

#[test]
fn a_lamp_that_is_back_gets_the_picture_at_once() {
    let mut state = state(1);
    let now = Instant::now();
    assert!(state.send(now, 0).unwrap());
    state.output.transport.is_gone = true;
    let later = now + Duration::from_secs(1);
    assert!(state.send(later, 0).is_err());
    state.output.transport.is_gone = false;
    assert!(state.send(later, 0).unwrap());
}

#[test]
fn the_last_answer_is_kept() {
    let mut state = state(20);
    let now = Instant::now();
    for (answers, refusal) in [
        (vec![], None),
        (
            vec![
                r#"{"method":"setPilot","env":"pro","error":{"code":-32602,"message":"Invalid params"}}"#,
            ],
            Some(-32602),
        ),
        (vec![], Some(-32602)),
        (
            vec![
                r#"{"method": "setPilot", "error": {"message": "Security error", "code": -32605}}"#,
            ],
            Some(-32605),
        ),
        (
            vec![r#"{"method":"setPilot","env":"pro","result":{"success":true}}"#],
            None,
        ),
        (vec![r#"{"error":{"code":"none"}}"#, "\"error\"", ""], None),
    ] {
        state.output.transport.answers.extend(answers);
        let _ = state.send(now, 0).unwrap();
        assert_eq!(state.refusal, refusal);
    }
}

#[test]
fn a_signature_is_pywizlights() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &KEY);
    let mut request = Vec::new();
    write_request(&mut request, b"{\"state\":true", Some(&key), 1_790_441_723);
    assert_eq!(
        String::from_utf8(request).unwrap(),
        concat!(
            r#"{"method":"setPilot","env":"pro","params":{"state":true,"sigTs":1790441723},"#,
            r#""hmac":"vARMv4JpVsxYabcBovABd25ISBzYT8+71v0CUtpU1sg="}"#
        )
    );
}

#[test]
fn a_color_gives_its_levels_back_at_its_brightness() {
    for min_dimming in 1..=100 {
        for peak in 1..=255 {
            for level in [0, 1, peak / 3, peak / 2, peak] {
                let (dimming, [r, g, b]) = dimmed([level, peak, 0], min_dimming);
                assert!((u32::from(min_dimming)..=100).contains(&dimming));
                assert!(r <= 255 && (1..=255).contains(&g) && b == 0);
                let shown = |channel: u32| (channel * dimming + 50) / 100;
                assert_eq!((shown(r), shown(g)), (u32::from(level), u32::from(peak)));
            }
        }
    }
}

#[test]
#[ignore = "manual packing measurement; no CI timing threshold"]
fn benchmark_request() {
    let key = hmac::Key::new(hmac::HMAC_SHA256, &KEY);
    for (name, widths, key) in [
        ("color", None, None),
        ("color signed", None, Some(&key)),
        ("runs", Some(vec![1; 12]), None),
        ("runs signed", Some(vec![1; 12]), Some(&key)),
    ] {
        let layout = Layout::new(widths, 258, 10, false).unwrap();
        let pixels: Vec<u8> = (0..layout.pixel_count() * 3)
            .map(|i| (i * 89) as u8)
            .collect();
        let (mut params, mut request) = (Vec::new(), Vec::new());
        for trial in 0..5 {
            let loops = 20_000;
            let begin = Instant::now();
            for _ in 0..loops {
                params.clear();
                layout.write(black_box(&pixels), &mut params);
                write_request(&mut request, &params, key, 1_790_441_723);
                black_box(&request);
            }
            let ns = begin.elapsed().as_nanos() / loops;
            println!(
                "wiz-request {name} bytes={} trial={trial} ns={ns}",
                request.len()
            );
        }
    }
}
