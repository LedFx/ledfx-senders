use super::*;
use std::collections::VecDeque;
use std::sync::{Arc, Mutex};
struct Script {
    steps: VecDeque<io::Result<usize>>,
    packets: Vec<Vec<u8>>,
    destinations: Vec<SocketAddrV4>,
    closed: bool,
    time: Option<Arc<Mutex<Instant>>>,
    /// A host with no route to the multicast groups: a send to one fails.
    no_multicast_route: bool,
}
impl DatagramTransport for Script {
    fn send_batch(&mut self, p: &[Datagram<'_>], _: Instant) -> io::Result<usize> {
        if let Some(t) = &self.time {
            *t.lock().unwrap() += Duration::from_millis(600);
        }
        if self.no_multicast_route && p.iter().any(|p| p.destination.ip().is_multicast()) {
            return Err(io::ErrorKind::NetworkUnreachable.into());
        }
        let n = self.steps.pop_front().unwrap_or(Ok(p.len()))?;
        self.packets
            .extend(p.iter().take(n).map(|p| p.bytes.to_vec()));
        self.destinations
            .extend(p.iter().take(n).map(|p| p.destination));
        Ok(n)
    }
    fn close(&mut self) {
        self.closed = true;
    }
}
const RECEIVER: &str = "127.0.0.1:5568";
const DISCOVERY_GROUP: &str = "239.255.250.214:5568";

/// A sync packet for the sync universe, as Python's sync_template builds it.
fn sync_packet(universe: u16) -> Vec<u8> {
    let mut sync = vec![0; 49];
    sync[45..47].copy_from_slice(&universe.to_be_bytes());
    sync
}
/// A three-universe sender to the given addresses, with sync universe 63999.
fn sender_to(destinations: [&str; 3]) -> Sender<Script> {
    let banks = Banks::new(
        vec![vec![0; 638]; 3],
        vec![(0, 0, 0, 1), (1, 1, 0, 1), (2, 2, 0, 1)],
        3,
    )
    .unwrap();
    Sender::new(
        banks,
        Script {
            steps: VecDeque::new(),
            packets: vec![],
            destinations: vec![],
            closed: false,
            time: None,
            no_multicast_route: false,
        },
        destinations.iter().map(|d| d.parse().unwrap()).collect(),
        sync_packet(63999),
        vec![vec![0; 120]],
        None,
    )
    .unwrap()
}
/// A unicast sender: every universe to one receiver.
fn sender() -> Sender<Script> {
    sender_to([RECEIVER; 3])
}
/// A multicast sender: each universe to its own group.
fn multicast_sender() -> Sender<Script> {
    sender_to(["239.255.0.1:5568", "239.255.0.2:5568", "239.255.0.3:5568"])
}
fn addresses(destinations: &[SocketAddrV4]) -> Vec<String> {
    destinations.iter().map(ToString::to_string).collect()
}
#[test]
fn prefixes_failure_preserves_commit_and_replays_committed() {
    for prefix in 0..=3 {
        let mut s = sender();
        s.banks.test_bytes(&[1, 2, 3]);
        s.send_prepared(0, 0.0).unwrap();
        s.service(0.0).unwrap();
        let before = s.banks.committed.clone();
        let counters = s.datagrams;
        s.transport.steps = if prefix == 0 {
            VecDeque::from([Err(io::Error::other("failed"))])
        } else {
            VecDeque::from([Ok(prefix), Err(io::Error::other("failed"))])
        };
        s.banks.test_bytes(&[9, 8, 7]);
        assert!(s.send_prepared(0, 0.1).is_err());
        assert_eq!(s.banks.committed, before);
        assert_eq!(s.datagrams, counters + prefix as u64);
        s.transport.steps.clear();
        let start = s.transport.packets.len();
        s.service(1.0).unwrap();
        assert_eq!(s.transport.packets.len() - start, 4);
        for (i, p) in s.transport.packets[start..start + 3].iter().enumerate() {
            assert_eq!(p[111], if i < prefix { 2 } else { 1 });
            assert_eq!(p[126..], before[i][126..]);
        }
    }
}
#[test]
fn partial_first_frame_requires_only_used_termination() {
    let mut s = sender();
    s.transport.steps = VecDeque::from([Ok(1), Err(io::Error::other("fail"))]);
    assert!(s.send_prepared(0, 0.0).is_err());
    let start = s.transport.packets.len();
    s.close(false, 0.0);
    assert_eq!(s.transport.packets.len() - start, 3);
    assert!(s.transport.packets[start..].iter().all(|p| p[112] == 0x40));
    assert!(s.transport.closed);
    s.close(true, 0.0);
    assert_eq!(s.transport.packets.len() - start, 3);
    assert!(s.send_prepared(0, 0.0).is_err());
    s.service(100.0).unwrap();
}
#[test]
fn deadline_stops_shutdown_and_releases_transport() {
    let mut s = sender();
    s.send_prepared(0, 0.0).unwrap();
    let time = Arc::new(Mutex::new(Instant::now()));
    let clock = time.clone();
    s.native_clock = Box::new(move || *clock.lock().unwrap());
    s.transport.time = Some(time);
    let start = s.datagrams;
    s.close(true, 0.0);
    assert!(s.datagrams - start <= 7);
    assert!(s.transport.closed);
}
#[test]
fn zero_progress_and_expired_deadline_are_errors() {
    let mut s = sender();
    s.transport.steps = VecDeque::from([Ok(0)]);
    assert!(s.send_prepared(0, 0.0).is_err());
    assert_eq!(s.datagrams, 0);
    s.send_prepared(0, 0.0).unwrap();
    let before = s.datagrams;
    let clock = Arc::new(Mutex::new(Instant::now()));
    let c = clock.clone();
    s.native_clock = Box::new(move || {
        let mut now = c.lock().unwrap();
        *now += Duration::from_secs(1);
        *now
    });
    // Discovery's missed deadline is counted; the refresh's fails service.
    assert!(s.service(1.0).is_err());
    assert_eq!(s.datagrams, before);
}

#[test]
fn discard_sender_does_not_allocate_after_setup() {
    let banks = Banks::new(vec![vec![0; 638]; 2049], vec![(0, 0, 0, 1)], 1).unwrap();
    let mut sender = Sender::new(
        banks,
        Transport::Memory(MemoryTransport {
            capture: false,
            packets: vec![],
        }),
        vec!["127.0.0.1:5568".parse().unwrap(); 2049],
        vec![0; 49],
        vec![vec![0; 120]],
        None,
    )
    .unwrap();
    let before = crate::buffer::test_allocation_count();
    for i in 0..100 {
        sender.send_prepared(0, i as f64).unwrap();
        sender.service(i as f64).unwrap();
    }
    assert_eq!(crate::buffer::test_allocation_count(), before);
}

#[test]
fn no_discovery_or_refresh_without_complete_first_frame() {
    for prefix in [1, 3] {
        let mut sender = sender();
        sender.service(100.0).unwrap();
        assert!(sender.transport.packets.is_empty());
        sender.transport.steps = VecDeque::from([Ok(prefix), Err(io::Error::other("failure"))]);
        assert!(sender.send_prepared(0, 0.0).is_err());
        assert!(!sender.committed);
        let before = sender.datagrams;
        sender.service(100.0).unwrap();
        assert_eq!(sender.datagrams, before);
        assert_eq!(sender.transport.packets.len(), prefix);
        sender.transport.steps.clear();
        let start = sender.transport.packets.len();
        sender.send_prepared(0, 100.0).unwrap();
        assert_eq!(
            sender.transport.packets[start..]
                .iter()
                .map(Vec::len)
                .collect::<Vec<_>>(),
            vec![638, 638, 638, 49]
        );
        sender.service(100.0).unwrap();
        assert_eq!(sender.transport.packets.last().unwrap().len(), 120);
    }
}

#[test]
fn unicast_sync_goes_to_the_receiver() {
    let mut s = sender();
    s.send_prepared(0, 0.0).unwrap();
    assert_eq!(addresses(&s.transport.destinations), vec![RECEIVER; 4]);
    assert_eq!(s.transport.packets[3].len(), 49);
}
#[test]
fn multicast_sync_goes_to_the_sync_universes_group() {
    let mut s = multicast_sender();
    s.send_prepared(0, 0.0).unwrap();
    assert_eq!(
        addresses(&s.transport.destinations),
        vec![
            "239.255.0.1:5568",
            "239.255.0.2:5568",
            "239.255.0.3:5568",
            "239.255.249.255:5568",
        ]
    );
    let mut s = multicast_sender();
    s.sync = sync_packet(1);
    s.sync_destination = sync_destination(&s.destinations, &s.sync, None);
    s.send_prepared(0, 0.0).unwrap();
    assert_eq!(s.transport.destinations[3].to_string(), "239.255.0.1:5568");
}
#[test]
fn unicast_without_a_multicast_route_sends_every_frame() {
    let mut s = sender();
    s.transport.no_multicast_route = true;
    for frame in 0..3 {
        s.send_prepared(0, f64::from(frame)).unwrap();
    }
    assert_eq!(addresses(&s.transport.destinations), vec![RECEIVER; 12]);
    assert_eq!(s.errors, 0);
}
#[test]
fn failed_discovery_never_fails_service_and_waits_its_interval() {
    let mut s = sender();
    s.send_prepared(0, 0.0).unwrap();
    s.transport.no_multicast_route = true;
    let sent = s.transport.destinations.len();
    // Discovery fails, and the refresh that is due still goes out.
    s.service(1.0).unwrap();
    assert_eq!(s.errors, 1);
    assert_eq!(
        addresses(&s.transport.destinations[sent..]),
        vec![RECEIVER; 4]
    );
    // Discovery is tried again after its ten seconds, not on every service.
    s.transport.no_multicast_route = false;
    let discovered = |s: &Sender<Script>| {
        s.transport
            .destinations
            .iter()
            .any(|d| d.to_string() == DISCOVERY_GROUP)
    };
    s.service(1.5).unwrap();
    assert!(!discovered(&s));
    s.service(11.0).unwrap();
    assert!(discovered(&s));
    assert_eq!(s.errors, 1);
}
#[test]
fn multicast_discovery_that_cannot_go_out_is_counted_not_raised() {
    let mut s = multicast_sender();
    s.send_prepared(0, 0.0).unwrap();
    s.transport.steps = VecDeque::from([Err(io::ErrorKind::NetworkUnreachable.into())]);
    s.service(0.0).unwrap();
    assert_eq!(s.errors, 1);
}
#[test]
fn multicast_data_that_cannot_go_out_fails_the_frame() {
    let mut s = multicast_sender();
    s.transport.no_multicast_route = true;
    let error = s.send_prepared(0, 0.0).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::NetworkUnreachable);
    assert!(!s.committed);
}
#[test]
fn multicast_sync_that_cannot_go_out_is_counted_not_raised() {
    let mut s = multicast_sender();
    s.transport.steps = VecDeque::from([Ok(3), Err(io::ErrorKind::NetworkUnreachable.into())]);
    s.send_prepared(0, 0.0).unwrap();
    assert!(s.committed);
    assert_eq!(s.errors, 1);
    // The sync that did not go out keeps its sequence number for the next.
    s.send_prepared(0, 0.1).unwrap();
    assert_eq!(s.transport.packets.last().unwrap()[44], 0);
}
#[test]
fn unicast_sync_that_cannot_go_out_fails_the_frame() {
    // Sync shares the receiver's connected socket: its error is the receiver's.
    let mut s = sender();
    s.transport.steps = VecDeque::from([Ok(3), Err(io::ErrorKind::ConnectionRefused.into())]);
    let error = s.send_prepared(0, 0.0).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused);
}
