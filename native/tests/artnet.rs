use super::*;
use crate::transport::MemoryTransport;
use crate::universes::{scatter, short_copy};
use std::hint::black_box;
use std::time::Instant;
#[test]
fn logical_stride_does_not_include_wire_padding() {
    let mut s = State::new(
        Output::new(probe(), "127.0.0.1:6454".parse().unwrap()),
        false,
        Clock::new(None),
    );
    let place = || Placement::new(3, Color::RGB, 0, 0, 1, &[], &[]).unwrap();
    let part = s.add(32765, 1, true, place()).unwrap();
    s.universes.fill(part, &[11, 22, 33]);
    s.send().unwrap();
    assert_eq!(s.output.transport.packets.len(), 3);
    for (i, p) in s.output.transport.packets.iter().enumerate() {
        assert_eq!(&p[18..], &[(i as u8 + 1) * 11, 0]);
        assert_eq!(u16::from_le_bytes([p[14], p[15]]), 32765 + i as u16);
    }
    assert!(s.add(32766, 1, true, place()).is_err());
}

struct Probe {
    prefix: usize,
    fail: bool,
    fail_sync: bool,
    closed: bool,
    deadlines: Vec<Instant>,
    packets: Vec<Vec<u8>>,
}
impl DatagramTransport for Probe {
    fn send_batch(
        &mut self,
        packets: &[Datagram<'_>],
        deadline: &mut Deadline,
    ) -> io::Result<usize> {
        self.deadlines.push(deadline.end(Instant::now));
        if self.fail || self.fail_sync && packets[0].bytes == ART_SYNC {
            return Err(io::Error::new(io::ErrorKind::WouldBlock, "injected"));
        }
        let n = packets.len().min(self.prefix);
        self.packets
            .extend(packets[..n].iter().map(|p| p.bytes.to_vec()));
        Ok(n)
    }
    fn close(&mut self) {
        self.closed = true;
    }
}
fn probe() -> Probe {
    Probe {
        prefix: 1024,
        fail: false,
        fail_sync: false,
        closed: false,
        deadlines: Vec::new(),
        packets: Vec::new(),
    }
}
fn accurate() -> Color {
    Color::new("RGB", Some("accurate")).unwrap()
}
/// One part of `pixels` LEDs with white, and its frame.
fn state<T: DatagramTransport>(pixels: usize, transport: T) -> (State<T>, Frame) {
    let mut s = State::new(
        Output::new(transport, "127.0.0.1:6454".parse().unwrap()),
        false,
        Clock::new(None),
    );
    let placement = Placement::new(pixels * 3, accurate(), 0, 0, 510, &[], &[]).unwrap();
    s.add(0, 510, true, placement).unwrap();
    let mut frame = Frame::new(pixels * 3, accurate()).unwrap();
    frame.input.bytes = vec![31; pixels * 3];
    (s, frame)
}
fn send<T: DatagramTransport>(s: &mut State<T>, frame: &mut Frame) -> io::Result<()> {
    assert!(s.universes.fill(0, frame.convert(false).unwrap()));
    s.send().and(Ok(()))
}
fn sequences<T: DatagramTransport>(s: &mut State<T>) -> Vec<u8> {
    s.universes.all().iter().map(|u| u.sequence).collect()
}
fn committed<T: DatagramTransport>(s: &mut State<T>) -> Vec<Vec<u8>> {
    s.universes.packets(Bank::Committed).1.to_vec()
}
fn discard() -> MemoryTransport {
    MemoryTransport {
        capture: false,
        packets: Vec::new(),
    }
}
#[test]
fn accepted_prefix_sequence_atomic_commit_and_blackout_failure() {
    let (mut s, mut frame) = state(400, probe());
    s.output.transport.prefix = 2;
    assert!(send(&mut s, &mut frame).is_err());
    assert_eq!(
        (sequences(&mut s), s.output.counters.datagrams),
        (vec![1, 1, 0, 0], 2)
    );
    assert_eq!(committed(&mut s)[0][21], 0);
    s.output.transport.fail = true;
    assert!(send(&mut s, &mut frame).is_err());
    assert_eq!(sequences(&mut s), [1, 1, 0, 0]);
    s.output.transport.fail = false;
    s.output.transport.prefix = 1024;
    send(&mut s, &mut frame).unwrap();
    assert_eq!(sequences(&mut s), [2, 2, 1, 1]);
    assert_eq!(committed(&mut s)[0][12], 2);
    assert_eq!(committed(&mut s)[0][21], 31);
    s.output.transport.fail = true;
    assert!(s.close(true).is_some());
    assert!(s.output.closed && s.output.transport.closed);
    let calls = s.output.transport.deadlines.len();
    assert!(s.close(true).is_none());
    assert_eq!(s.output.transport.deadlines.len(), calls);
}
#[test]
fn an_art_sync_only_follows_a_whole_frame_and_its_failure_fails_the_frame() {
    let (mut s, mut frame) = state(400, probe());
    s.sync = true;
    s.output.transport.prefix = 2;
    assert!(send(&mut s, &mut frame).is_err());
    assert!(s.output.transport.packets.iter().all(|p| p != ART_SYNC));
    s.output.transport.prefix = 1024;
    send(&mut s, &mut frame).unwrap();
    assert_eq!(s.output.transport.packets.last().unwrap(), ART_SYNC);
    let deadlines = &s.output.transport.deadlines;
    assert_eq!(
        deadlines[deadlines.len() - 2],
        deadlines[deadlines.len() - 1]
    );
    let before = committed(&mut s);
    frame.input.bytes.fill(9);
    s.output.transport.fail_sync = true;
    assert!(send(&mut s, &mut frame).is_err());
    assert_eq!(s.output.counters.errors, 2);
    assert_eq!(committed(&mut s), before);
}
#[test]
fn a_picture_that_failed_goes_out_whole_with_the_next() {
    let (mut s, mut frame) = state(400, probe());
    // A second light, in the last of the four universes.
    let place = Placement::new(3, Color::RGB, 0, 400, 510, &[], &[]).unwrap();
    let other = s.add(3, 510, true, place).unwrap();
    s.universes.fill(other, &[7; 3]);
    s.output.transport.prefix = 2;
    assert!(send(&mut s, &mut frame).is_err());
    s.output.transport.prefix = 1024;
    frame.input.bytes.fill(9);
    let start = s.output.transport.packets.len();
    send(&mut s, &mut frame).unwrap();
    // Accurate white takes the 9 out of red, green and blue.
    let levels = |p: &Vec<u8>| [p[18 + 3], p[18 + 400]];
    assert_eq!(levels(&s.output.transport.packets[start]), [9, 0]);
    // The last universe begins in the middle of an LED.
    assert_eq!(s.output.transport.packets[start + 3][18 + 1], 9);
    assert_eq!(
        s.output.transport.packets[start + 3][18 + 400..18 + 403],
        [7; 3]
    );
    s.output.transport.fail = true;
    assert!(s.remove(other).is_some());
    s.output.transport.fail = false;
    let start = s.output.transport.packets.len();
    s.send().unwrap();
    assert_eq!(s.output.transport.packets.len() - start, 4);
    assert_eq!(s.output.transport.packets[start + 3][18 + 1], 9);
    assert_eq!(
        s.output.transport.packets[start + 3][18 + 400..18 + 403],
        [0; 3]
    );
}
#[test]
fn what_a_failed_removal_leaves_lit_goes_dark_with_the_next_packets() {
    for prefix in 0..4 {
        for closing in [false, true] {
            let (mut s, mut frame) = state(400, probe());
            send(&mut s, &mut frame).unwrap();
            s.output.transport.prefix = prefix;
            assert!(s.remove(0).is_some());
            s.output.transport.prefix = 1024;
            // Three times, all at once if nothing comes after it.
            let expected: &[usize] = if closing { &[12, 0] } else { &[4, 4, 4, 0] };
            for &expected in expected {
                let start = s.output.transport.packets.len();
                if closing {
                    assert_eq!(s.close(true), None);
                } else {
                    s.send().unwrap();
                }
                let packets = &s.output.transport.packets[start..];
                assert_eq!(packets.len(), expected);
                assert!(packets.iter().all(|p| p[18..].iter().all(|b| *b == 0)));
            }
            assert_eq!(s.remove(0), None);
        }
    }
}
thread_local! {
    static NOW: std::cell::Cell<f64> = const { std::cell::Cell::new(0.0) };
}
/// For two lights, by a clock that `serviced` sets.
fn timed() -> State<Probe> {
    NOW.set(0.0);
    State::new(
        Output::new(probe(), "127.0.0.1:6454".parse().unwrap()),
        false,
        Clock::new(Some(Box::new(|| Duration::from_secs_f64(NOW.get())))),
    )
}
/// Add a light of one LED, whose universe has so many channels.
fn light(s: &mut State<Probe>, universe: usize, channel: usize, size: usize) -> usize {
    let place = Placement::new(3, Color::RGB, 0, channel, size, &[], &[]).unwrap();
    s.add(universe, size, true, place).unwrap()
}
/// Each universe that a call sends, with its levels.
fn sent(
    s: &mut State<Probe>,
    call: impl FnOnce(&mut State<Probe>) -> io::Result<bool>,
) -> Vec<(u8, Vec<u8>)> {
    let start = s.output.transport.packets.len();
    let _ = call(s);
    let packets = &s.output.transport.packets[start..];
    let levels = packets.iter().map(|p| {
        assert_eq!(
            usize::from(u16::from_be_bytes([p[16], p[17]])),
            p.len() - 18
        );
        (p[14], p[18..].to_vec())
    });
    levels.collect()
}
fn service_in_a_second(s: &mut State<Probe>) -> io::Result<bool> {
    NOW.set(NOW.get() + 1.0);
    s.service(false)
}
#[test]
fn a_light_that_is_gone_goes_dark_three_times_and_again_after_an_error() {
    let (mut s, dark) = (timed(), (1, vec![0; 4]));
    let gone = light(&mut s, 1, 0, 3);
    let stays = light(&mut s, 2, 0, 3);
    s.universes.fill(gone, &[7; 3]);
    s.universes.fill(stays, &[9; 3]);
    s.send().unwrap();
    let lit = (2, vec![9, 9, 9, 0]);
    let both = vec![dark.clone(), lit.clone()];
    assert_eq!(sent(&mut s, |s| Ok(s.remove(gone).is_none())), [dark]);
    assert_eq!(sent(&mut s, service_in_a_second), both);
    // The system says now that what it took before never arrived.
    s.output.transport.fail = true;
    assert_eq!(sent(&mut s, State::send), []);
    s.output.transport.fail = false;
    for call in [State::send, service_in_a_second, State::send] {
        assert_eq!(sent(&mut s, call), both);
    }
    assert_eq!(sent(&mut s, service_in_a_second), [lit]);
    // No light is left: nothing but the dark packets goes out.
    s.remove(stays);
    for count in [1, 1, 0, 0] {
        assert_eq!(sent(&mut s, service_in_a_second).len(), count);
    }
    // Without a later call they go out at the end.
    let again = light(&mut s, 1, 0, 3);
    s.universes.fill(again, &[7; 3]);
    s.send().unwrap();
    s.remove(again);
    s.send().unwrap();
    assert_eq!(sent(&mut s, |s| Ok(s.close(false).is_none())).len(), 3);
}
#[test]
fn a_universe_is_repeated_as_it_went_out_while_a_new_light_waits() {
    let mut s = timed();
    let first = light(&mut s, 1, 0, 4);
    s.universes.fill(first, &[7; 3]);
    s.send().unwrap();
    let as_it_was = [(1, vec![7, 7, 7, 0])];
    // Its channels are beyond the end of the packets so far.
    let second = light(&mut s, 1, 5, 9);
    assert_eq!(sent(&mut s, service_in_a_second), as_it_was);
    s.universes.fill(second, &[9; 3]);
    for _ in 0..3 {
        assert_eq!(sent(&mut s, service_in_a_second), as_it_was);
    }
    let both = [(1, vec![7, 7, 7, 0, 0, 9, 9, 9, 0, 0])];
    for call in [State::send, service_in_a_second, State::send] {
        assert_eq!(sent(&mut s, call), both);
    }
    let dark = [(1, vec![7, 7, 7, 0, 0, 0, 0, 0, 0, 0])];
    assert_eq!(sent(&mut s, |s| Ok(s.remove(second).is_none())), dark);
}
#[test]
fn a_picture_that_failed_leaves_nothing_lit_beyond_the_end_of_the_last_one() {
    let mut s = timed();
    let first = light(&mut s, 1, 0, 4);
    let far = light(&mut s, 2, 0, 4);
    s.universes.fill(first, &[7; 3]);
    s.universes.fill(far, &[7; 3]);
    s.send().unwrap();
    let second = light(&mut s, 1, 5, 9);
    s.universes.fill(second, &[9; 3]);
    // Universe 1 goes out with the new light, universe 2 doesn't.
    s.output.transport.prefix = 1;
    assert!(s.send().is_err());
    s.output.transport.prefix = 1024;
    let dark = [(1, vec![7, 7, 7, 0, 0, 0, 0, 0, 0, 0])];
    assert_eq!(sent(&mut s, |s| Ok(s.remove(second).is_none())), dark);
}
#[test]
fn a_light_takes_over_a_universe_that_is_still_going_dark() {
    let mut s = timed();
    let long = light(&mut s, 1, 5, 9);
    s.universes.fill(long, &[7; 3]);
    s.send().unwrap();
    s.output.transport.fail = true;
    assert!(s.remove(long).is_some());
    s.output.transport.fail = false;
    // Its own packets would be too short to turn the other dark.
    let short = light(&mut s, 1, 0, 4);
    s.universes.fill(short, &[9; 3]);
    let both = [(1, vec![9, 9, 9, 0, 0, 0, 0, 0, 0, 0])];
    assert_eq!(sent(&mut s, State::send), both);
}
#[test]
fn frame_and_cleanup_each_use_one_total_budget() {
    let (mut s, mut frame) = state(140_000, probe());
    send(&mut s, &mut frame).unwrap();
    assert_eq!(s.output.transport.deadlines.len(), 2);
    assert_eq!(
        s.output.transport.deadlines[0],
        s.output.transport.deadlines[1]
    );
    s.close(true);
    // The dark picture goes out three times.
    let (sending, closing) = s.output.transport.deadlines.split_at(2);
    assert_eq!(closing.len(), 6);
    assert!(closing.iter().all(|deadline| *deadline == closing[0]));
    assert!(closing[0] > sending[0]);
    assert!(
        s.output.transport.packets[s.output.transport.packets.len() / 4..]
            .iter()
            .all(|p| p[18..].iter().all(|b| *b == 0))
    );
}
#[test]
fn warm_native_transform_and_pack_allocate_nothing() {
    let (mut s, mut frame) = state(50_000, discard());
    frame.input.kind = 2;
    frame.input.doubles = vec![3.5; 150_000];
    // A second part, in the last universe, never has a new frame.
    let last = (200_000 - 1) / 510;
    let idle = Placement::new(3, Color::RGB, 0, 400, 510, &[], &[]).unwrap();
    let idle = s.add(last, 510, true, idle).unwrap();
    s.universes.fill(idle, &[7; 3]);
    send(&mut s, &mut frame).unwrap();
    let before = crate::buffer::test_allocation_count();
    for _ in 0..10 {
        send(&mut s, &mut frame).unwrap();
    }
    assert_eq!(crate::buffer::test_allocation_count(), before);
}
#[test]
#[ignore]
fn benchmark_artnet_stages() {
    use std::hint::black_box;
    for pixels in [170, 50_000] {
        for kind in [0, 1, 2] {
            for grouped in [false, true] {
                let (mut s, mut frame) = state(pixels, discard());
                if grouped {
                    s.universes.remove(0);
                    let color = Color::new("BRG", Some("accurate")).unwrap();
                    let (before, after) = (&[255, 128], &[64]);
                    let place = Placement::new(pixels * 3, color, 7, 8, 512, before, after);
                    s.add(0, 512, true, place.unwrap()).unwrap();
                    frame = Frame::new(pixels * 3, color).unwrap();
                }
                let part = usize::from(grouped);
                frame.input.kind = kind;
                frame.input.bytes = vec![31; pixels * 3];
                frame.input.floats = vec![37.75; pixels * 3];
                frame.input.doubles = vec![37.75; pixels * 3];
                let n = if pixels == 170 { 20000 } else { 200 };
                for trial in 0..5 {
                    let start = Instant::now();
                    for _ in 0..n {
                        black_box(black_box(&mut frame).convert(false).unwrap());
                    }
                    let numeric_ns = start.elapsed().as_nanos() / n;
                    let bytes = frame.convert(false).unwrap();
                    let start = Instant::now();
                    for _ in 0..n {
                        s.universes.fill(part, black_box(bytes));
                    }
                    let pack_ns = start.elapsed().as_nanos() / n;
                    let start = Instant::now();
                    for _ in 0..n {
                        s.universes.fill(part, frame.convert(false).unwrap());
                        s.send().unwrap();
                    }
                    println!(
                        "artnet-stage grouped={grouped} pixels={pixels} kind={kind} trial={trial} numeric_ns={numeric_ns} pack_ns={pack_ns} discard_ns={}",
                        start.elapsed().as_nanos() / n
                    );
                }
            }
        }
    }
}

/// Spans of whole groups, and packets with room for them.
fn grouped(pixels: usize, start: usize, size: usize, group: usize) -> (Placement, Vec<Vec<u8>>) {
    let color = Color::new("BRG", Some("accurate")).unwrap();
    let (before, after) = (&[255, 128], &[64]);
    let place = Placement::new(pixels * 3, color, group, start, size, before, after).unwrap();
    let packets = (0..place.universes)
        .map(|number| template(number as u16, size, true))
        .collect();
    (place, packets)
}

#[test]
fn short_spans_go_where_the_others_go() {
    for group in [0, 1, 3, 7, 8, 9, 10, 11, 16, 64, 170] {
        for start in [0, 8, 511] {
            let (place, mut expected) = grouped(1013, start, 511, group);
            let mut actual = expected.clone();
            let input: Vec<u8> = (0..1013 * 4).map(|i| (i * 71) as u8).collect();
            scatter(&mut expected, LEVELS, &place.spans, &input, |to, from| {
                to.copy_from_slice(from)
            });
            scatter(&mut actual, LEVELS, &place.spans, &input, short_copy);
            assert_eq!(actual, expected);
        }
    }
}

#[test]
#[ignore = "paired bounded short-span candidate and retained reference"]
fn benchmark_short_spans() {
    for pixels in [170, 50000] {
        for group in [0, 1, 3, 7, 8, 9, 10, 11, 16, 64, 170] {
            let (place, mut packets) = grouped(pixels, 8, 512, group);
            let input = vec![17; pixels * 4];
            let loops = if pixels == 170 { 10000 } else { 500 };
            for trial in 0..7 {
                for candidate in if trial % 2 == 0 {
                    [false, true]
                } else {
                    [true, false]
                } {
                    let began = Instant::now();
                    for _ in 0..loops {
                        let input = black_box(&input);
                        if candidate {
                            scatter(&mut packets, LEVELS, &place.spans, input, short_copy);
                        } else {
                            scatter(&mut packets, LEVELS, &place.spans, input, |to, from| {
                                to.copy_from_slice(from)
                            });
                        }
                        black_box(&packets);
                    }
                    println!(
                        "short-span pixels={pixels} group={group} trial={trial} candidate={candidate} ns={}",
                        began.elapsed().as_nanos() / loops
                    );
                }
            }
        }
    }
}
