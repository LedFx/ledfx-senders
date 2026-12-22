use super::*;
use crate::transport::Datagram;
use std::{
    hint::black_box,
    io,
    time::{Duration, Instant},
};

const RGB: ChannelOrder = ChannelOrder::Three([0, 1, 2]);
const WRGB: ChannelOrder = ChannelOrder::Four([3, 0, 1, 2]);
const TOKEN_A: Token = [1, 2, 3, 4, 5, 6, 7, 8];

/// A strip: each LED shows the pixel of its own number.
fn strip(version: u8, leds: usize, order: ChannelOrder) -> Result<Datagrams, &'static str> {
    Datagrams::new(version, TOKEN_A, leds, (0..leds).collect(), order)
}

#[test]
fn each_version_has_its_limit() {
    assert!(strip(1, 255, RGB).is_ok());
    assert!(strip(1, 256, RGB).is_err());
    // 10 header bytes, then whole LEDs up to 65507 bytes.
    assert_eq!(strip(2, 21832, RGB).unwrap().packets[0].len(), 65506);
    assert!(strip(2, 21833, RGB).is_err());
    assert_eq!(strip(3, 76800, RGB).unwrap().packets.len(), 256);
    assert!(strip(3, 76801, RGB).is_err());
    assert_eq!(strip(3, 57600, WRGB).unwrap().packets.len(), 256);
    assert!(strip(3, 57601, WRGB).is_err());
}

#[test]
fn channel_order_names_each_channel_once() {
    for order in [&[0, 1][..], &[0, 1, 1], &[1, 2, 3], &[0, 1, 2, 3, 4], &[]] {
        assert!(ChannelOrder::new(order).is_err(), "{order:?}");
    }
    assert_eq!(ChannelOrder::new(&[3, 0, 1, 2]).unwrap().channels(), 4);
}

/// Accepts the first datagrams of a frame only, as a full socket buffer does.
struct AcceptsOne;
impl DatagramTransport for AcceptsOne {
    fn send_batch(&mut self, _: &[Datagram<'_>], deadline: Instant) -> io::Result<usize> {
        let left = deadline.saturating_duration_since(Instant::now());
        assert!(left <= Duration::from_millis(200) && left > Duration::ZERO);
        Ok(1)
    }
    fn close(&mut self) {}
}

#[test]
fn a_frame_that_goes_out_in_part_is_an_error() {
    let mut state = State {
        datagrams: strip(3, 301, RGB).unwrap(),
        channels: Channels::default(),
        transport: AcceptsOne,
        destination: "127.0.0.1:7777".parse().unwrap(),
        closed: false,
    };
    state.channels.test_bytes(vec![0; 903]);
    assert!(matches!(
        state.send(),
        Err(SendError::Transport(e)) if e.kind() == io::ErrorKind::TimedOut
    ));
}

#[test]
#[ignore = "manual packing measurement; no CI timing threshold"]
fn benchmark_fill() {
    for (leds, order) in [(250, RGB), (250, WRGB), (1200, RGB), (1200, WRGB)] {
        let pixels = 1024;
        let frame: Vec<u8> = (0..pixels * order.channels()).map(|i| i as u8).collect();
        let scattered = (0..leds).map(|led| led * 389 % pixels).collect();
        let mut datagrams = Datagrams::new(3, TOKEN_A, pixels, scattered, order).unwrap();
        for trial in 0..5 {
            let loops = 20_000;
            let begin = Instant::now();
            for _ in 0..loops {
                datagrams.fill(black_box(&frame));
                black_box(&datagrams.packets);
            }
            println!(
                "twinkly-fill leds={leds} channels={} trial={trial} ns={}",
                order.channels(),
                begin.elapsed().as_nanos() / loops
            );
        }
    }
}
