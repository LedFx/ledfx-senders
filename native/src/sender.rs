//! E1.31 (sACN), after ANSI E1.31-2025: the streams of one sender and their end.
use crate::clock::Clock;
use crate::output::{Counters, with_descriptors};
use crate::transport::{Datagram, DatagramTransport, Deadline, FRAME_TIMEOUT};
use crate::universes::{Bank, Universe, Universes};
use std::{
    io,
    net::{Ipv4Addr, SocketAddrV4},
    time::{Duration, Instant},
};

/// The sync packet's Synchronization Address, two bytes in network order.
const SYNC_ADDRESS: usize = 45;
const E131_PORT: u16 = 5568;
/// Where the levels begin in a data packet.
const LEVELS: usize = 126;
/// A picture goes out this often before the same one is left out (ANSI E1.31-2025, 6.6.2).
const REPEATS: u8 = 3;
/// It is then repeated after 0.8 s or, on time, 1.0 s: `service` is to be called twice a
/// second. The universes are announced every ten seconds. A source that is silent for 2.5 s
/// is dropped.
const REFRESH: Duration = Duration::from_millis(800);
/// How often a dark picture, and the mark that ends a stream, go out: one can get lost.
/// ANSI E1.31-2025 asks for three of both, in 6.6.2 before a source falls silent with a
/// picture that doesn't change, and in 6.2.6.
const GOODBYES: usize = 3;
const DISCOVERY: Duration = Duration::from_secs(10);

/// Where a frame's sync packet goes. A unicast sender sends it to its receiver,
/// after the data and on the same connected socket, so a host with no route to
/// the multicast groups still synchronizes it. ANSI E1.31-2025 §6.3.3.1 lets a
/// receiver ignore a sync packet sent to a multicast address that is not its
/// Synchronization Address's group; one sent to the receiver itself is not
/// such a packet. A multicast sender sends it to the group of the universe the
/// sync packet names, 239.255.<high byte>.<low byte>. Nothing goes there without one.
fn sync_destination(receiver: Option<SocketAddrV4>, sync: &[u8]) -> SocketAddrV4 {
    receiver.unwrap_or_else(|| {
        let address = sync.get(SYNC_ADDRESS..SYNC_ADDRESS + 2);
        let [high, low] = address.map_or([0, 0], |a| [a[0], a[1]]);
        SocketAddrV4::new(Ipv4Addr::new(239, 255, high, low), E131_PORT)
    })
}
/// Whether a deadline is over. Never in memory, where nothing waits: a test on a computer
/// that stands still for a moment must not lose its frame.
fn late(
    transport: &impl DatagramTransport,
    clock: impl Fn() -> Instant,
    deadline: &Deadline,
) -> bool {
    transport.can_wait() && deadline.is_over(clock)
}
pub struct Sender<T: DatagramTransport> {
    pub universes: Universes,
    pub transport: T,
    pub closed: bool,
    sync_destination: SocketAddrV4,
    discovery_destination: SocketAddrV4,
    /// Empty for none: the data packets then name no Synchronization Address.
    sync: Vec<u8>,
    /// The packets that name the universes of all parts.
    discovery: Vec<Vec<u8>>,
    sync_sequence: u8,
    native_clock: Box<dyn Fn() -> Instant + Send>,
    clock: Clock,
    /// Whether staging has a picture that has not gone out.
    unsent: bool,
    /// How many pictures with the levels of the last one went out, one after the other.
    repeats: u8,
    last_data: Option<Instant>,
    last_discovery: Option<Instant>,
    pub counters: Counters,
}
impl<T: DatagramTransport> Sender<T> {
    /// To one receiver, or with None to the multicast groups. All goes to
    /// `override_destination` if there is one.
    pub fn new(
        transport: T,
        receiver: Option<SocketAddrV4>,
        sync: Vec<u8>,
        override_destination: Option<SocketAddrV4>,
        clock: Clock,
    ) -> io::Result<Self> {
        if !sync.is_empty() && sync.len() != 49 {
            return Err(io::Error::new(
                io::ErrorKind::InvalidInput,
                "invalid sync template",
            ));
        }
        Ok(Self {
            native_clock: Box::new(Instant::now),
            universes: Universes::new(LEVELS),
            transport,
            closed: false,
            sync_destination: sync_destination(override_destination.or(receiver), &sync),
            discovery_destination: override_destination
                .unwrap_or_else(|| "239.255.250.214:5568".parse().unwrap()),
            sync,
            discovery: Vec::new(),
            sync_sequence: 0,
            clock,
            unsent: false,
            repeats: 0,
            last_data: None,
            last_discovery: None,
            counters: Counters::default(),
        })
    }
    pub fn set_discovery(&mut self, discovery: Vec<Vec<u8>>) -> Result<(), &'static str> {
        if discovery.is_empty() || discovery.len() > 128 || discovery.iter().any(|p| p.len() < 120)
        {
            return Err("invalid discovery packets");
        }
        self.discovery = discovery;
        Ok(())
    }
    /// Send the packets of the universes that `which` picks, and then a sync packet,
    /// unless they end their streams.
    fn transmit(
        &mut self,
        bank: Bank,
        termination: bool,
        deadline: &mut Deadline,
        which: impl Fn(&Universe) -> bool,
    ) -> io::Result<()> {
        with_descriptors!(self.universes.all().len(), |N| {
            self.transmit_chunks::<N>(bank, termination, deadline, which)
        })
    }
    fn transmit_chunks<const N: usize>(
        &mut self,
        bank: Bank,
        termination: bool,
        deadline: &mut Deadline,
        which: impl Fn(&Universe) -> bool,
    ) -> io::Result<()> {
        let (universes, packets) = self.universes.packets(bank);
        for (universe, p) in universes.iter().zip(packets.iter_mut()) {
            p[111] = universe.sequence;
            // Without sync packets Force_Synchronization, so that a node that waits for those
            // of an earlier stream gives up after 2.5 s. Not with them: rpidmx512 then
            // never starts to wait, and its universes change one by one.
            p[112] = match (termination, self.sync.is_empty()) {
                (true, _) => 0x40,
                (false, true) => 0x20,
                (false, false) => 0,
            };
        }
        // Bounded stack descriptors avoid per-frame heap allocation. Each
        // chunk remains borrowed from the bank until all accepted suffixes finish.
        let mut next = 0;
        while next < packets.len() {
            let mut indices = [0usize; N];
            let mut datagrams: [Datagram<'_>; N] = std::array::from_fn(|_| Datagram {
                bytes: &[],
                destination: self.sync_destination,
            });
            let mut count = 0;
            while next < packets.len() && count < N {
                let i = next;
                next += 1;
                if !which(&universes[i]) {
                    continue;
                }
                indices[count] = i;
                datagrams[count] = Datagram {
                    bytes: &packets[i],
                    destination: universes[i].destination,
                };
                count += 1;
            }
            let mut offset = 0;
            while offset < count {
                if late(&self.transport, &self.native_clock, deadline) {
                    self.counters.errors += 1;
                    return Err(io::Error::new(io::ErrorKind::TimedOut, "sender deadline"));
                }
                match self
                    .transport
                    .send_batch(&datagrams[offset..count], deadline)
                {
                    Ok(n) if n > 0 && n <= count - offset => {
                        for (d, &i) in datagrams[offset..offset + n]
                            .iter()
                            .zip(&indices[offset..offset + n])
                        {
                            self.counters.datagrams += 1;
                            self.counters.bytes += d.bytes.len() as u64;
                            universes[i].sequence = universes[i].sequence.wrapping_add(1);
                            universes[i].used = true;
                        }
                        offset += n;
                    }
                    Ok(_) => {
                        self.counters.errors += 1;
                        return Err(io::Error::new(
                            io::ErrorKind::WriteZero,
                            "invalid accepted prefix",
                        ));
                    }
                    Err(e) => {
                        self.counters.errors += 1;
                        return Err(e);
                    }
                }
            }
        }
        if termination || self.sync.is_empty() {
            return Ok(());
        }
        match self.send_sync(deadline) {
            // A multicast sync is not frame data, and the data went out: the
            // failure is counted, not raised. A unicast sync goes to the
            // receiver on the data's socket, so its error is the receiver's,
            // and the OS reports that once: it fails the frame like the data.
            Err(_) if self.sync_destination.ip().is_multicast() => Ok(()),
            result => result,
        }
    }
    fn send_sync(&mut self, deadline: &mut Deadline) -> io::Result<()> {
        if late(&self.transport, &self.native_clock, deadline) {
            self.counters.errors += 1;
            return Err(io::Error::new(io::ErrorKind::TimedOut, "sync deadline"));
        }
        self.sync[44] = self.sync_sequence;
        let d = Datagram {
            bytes: &self.sync,
            destination: self.sync_destination,
        };
        match self.transport.send_batch(&[d], deadline) {
            Ok(1) => {
                self.counters.datagrams += 1;
                self.counters.bytes += 49;
                self.sync_sequence = self.sync_sequence.wrapping_add(1);
                Ok(())
            }
            Ok(_) => {
                self.counters.errors += 1;
                Err(io::Error::new(
                    io::ErrorKind::WriteZero,
                    "sync not accepted",
                ))
            }
            Err(e) => {
                self.counters.errors += 1;
                Err(e)
            }
        }
    }
    /// Send universe discovery when it is due. Discovery goes only to its
    /// multicast group, and is not frame data, so it never fails a frame: a
    /// failure is counted in `errors` and tried again at the next interval.
    fn announce(&mut self, now: Instant, deadline: &mut Deadline) {
        if self
            .last_discovery
            .is_some_and(|last| now - last < DISCOVERY)
        {
            return;
        }
        self.last_discovery = Some(now);
        // send_discovery counts its failure, and nothing else can take it.
        let _ = self.send_discovery(deadline);
    }
    fn send_discovery(&mut self, deadline: &mut Deadline) -> io::Result<()> {
        let mut storage: [Datagram<'_>; 128] = std::array::from_fn(|_| Datagram {
            bytes: &[],
            destination: self.discovery_destination,
        });
        for (d, p) in storage.iter_mut().zip(&self.discovery) {
            *d = Datagram {
                bytes: p,
                destination: self.discovery_destination,
            };
        }
        let packets = &storage[..self.discovery.len()];
        let mut offset = 0;
        while offset < packets.len() {
            if late(&self.transport, &self.native_clock, deadline) {
                self.counters.errors += 1;
                return Err(io::Error::new(
                    io::ErrorKind::TimedOut,
                    "discovery deadline",
                ));
            }
            match self.transport.send_batch(&packets[offset..], deadline) {
                Ok(n) if n > 0 && n <= packets.len() - offset => {
                    self.counters.datagrams += n as u64;
                    self.counters.bytes += packets[offset..offset + n]
                        .iter()
                        .map(|p| p.bytes.len() as u64)
                        .sum::<u64>();
                    offset += n;
                }
                Ok(_) => {
                    self.counters.errors += 1;
                    return Err(io::Error::new(
                        io::ErrorKind::WriteZero,
                        "discovery not accepted",
                    ));
                }
                Err(e) => {
                    self.counters.errors += 1;
                    return Err(e);
                }
            }
        }
        Ok(())
    }
    /// Send one picture of all parts. One without a new frame shows its last. False if
    /// there is nothing to show yet, or nothing new.
    pub fn send(&mut self) -> io::Result<bool> {
        let now = (self.native_clock)();
        self.universes.stage();
        // After an error the receivers may have any part of the picture.
        if self.unsent || !self.universes.unchanged() {
            self.repeats = 0;
        } else if self.repeats >= REPEATS && !self.due(self.clock.at(now)) {
            self.universes.commit();
            return Ok(false);
        }
        self.unsent = true;
        self.transmit_staging(now, &mut Deadline::of_frame())
    }
    /// Whether the last picture has to go out again by now.
    fn due(&self, time: Instant) -> bool {
        self.last_data.is_none_or(|last| time - last >= REFRESH)
    }
    fn transmit_staging(&mut self, now: Instant, deadline: &mut Deadline) -> io::Result<bool> {
        // Also what a remove() that failed could not turn dark.
        let sending = |u: &Universe| u.live() || u.left();
        let picture = self.universes.all().iter().any(sending);
        if picture {
            self.transmit(Bank::Staging, false, deadline, sending)?;
            self.universes.commit();
            self.last_data = Some(self.clock.at(now));
            self.repeats = self.repeats.saturating_add(1);
            self.end_left(deadline);
        }
        self.unsent = false;
        Ok(picture)
    }
    /// Announce the universes, and send the newest picture again, when that is due, or with
    /// `again` in any case. Says whether the picture went out.
    pub fn service(&mut self, again: bool) -> io::Result<bool> {
        if self.closed {
            return Ok(false);
        }
        let now = (self.native_clock)();
        let deadline = &mut Deadline::at(now + FRAME_TIMEOUT);
        let time = self.clock.at(now);
        // Maintenance never advertises or refreshes an uninitialized source.
        if self.universes.all().iter().any(|u| u.used) {
            self.announce(time, deadline);
        }
        if self.unsent {
            return self.transmit_staging(now, deadline);
        }
        let sending = |u: &Universe| u.used;
        if !(again || self.due(time)) || !self.universes.all().iter().any(sending) {
            return Ok(false);
        }
        self.transmit(Bank::Committed, false, deadline, sending)?;
        self.last_data = Some(time);
        self.repeats = self.repeats.saturating_add(1);
        self.end_left(deadline);
        Ok(true)
    }
    /// Take a part out. Its channels go dark at once; the others keep the picture that
    /// went out last. A universe without another part ends its stream. If that fails, it
    /// gives the error, and the next send or refresh does it.
    pub fn remove(&mut self, part: usize) -> Option<String> {
        let numbers = self.universes.remove(part)?;
        // If it can't go dark now, the next send has to do it.
        self.repeats = 0;
        let dark = |u: &Universe| u.left() || u.used && numbers.contains(&usize::from(u.number));
        if self.closed || !self.universes.all().iter().any(dark) {
            return None;
        }
        let deadline = &mut Deadline::at((self.native_clock)() + Duration::from_secs(1));
        self.transmit(Bank::Committed, false, deadline, dark)
            .and_then(|()| self.darken(GOODBYES - 1, deadline, Universe::left))
            .and_then(|()| self.end(deadline, Universe::left))
            .err()
            .map(|e| e.to_string())
    }
    /// End all streams, after a dark picture with `blackout`. Gives the error if that
    /// can't go out.
    pub fn close(&mut self, blackout: bool) -> Option<String> {
        if self.closed {
            return None;
        }
        self.closed = true;
        let deadline = &mut Deadline::at((self.native_clock)() + Duration::from_secs(1));
        let mut result = Ok(());
        let dark = |u: &Universe| u.taken() || u.left();
        if blackout && self.universes.all().iter().any(dark) {
            self.universes.clear();
            result = self.darken(GOODBYES, deadline, dark);
        }
        let ended = self.end(deadline, |u| u.used);
        self.transport.close();
        result.and(ended).err().map(|e| e.to_string())
    }
    /// End the streams of the universes whose last part is gone, after they went dark.
    /// It isn't frame data, so a failure is counted, not raised: they stay `left`, and
    /// the next picture tries it again.
    fn end_left(&mut self, deadline: &mut Deadline) {
        if self.universes.all().iter().any(Universe::left) {
            let _ = self
                .darken(GOODBYES - 1, deadline, Universe::left)
                .and_then(|()| self.end(deadline, Universe::left));
        }
    }
    /// Send the committed picture so many times. One packet can get lost, and a receiver
    /// may keep the last levels when the stream ends.
    fn darken(
        &mut self,
        times: usize,
        deadline: &mut Deadline,
        which: impl Fn(&Universe) -> bool,
    ) -> io::Result<()> {
        if !self.universes.all().iter().any(&which) {
            return Ok(());
        }
        (0..times).try_for_each(|_| self.transmit(Bank::Committed, false, deadline, &which))
    }
    /// End the streams of the universes that `which` picks. Gives the first error.
    fn end(
        &mut self,
        deadline: &mut Deadline,
        which: impl Fn(&Universe) -> bool,
    ) -> io::Result<()> {
        let mut result = Ok(());
        if !self.universes.all().iter().any(&which) {
            return result;
        }
        for _ in 0..GOODBYES {
            if late(&self.transport, &self.native_clock, deadline) {
                let late = io::Error::new(io::ErrorKind::TimedOut, "shutdown deadline");
                result = result.and(Err(late));
                break;
            }
            result = result.and(self.transmit(Bank::Committed, true, deadline, &which));
        }
        if result.is_ok() {
            for universe in self.universes.all() {
                if which(universe) {
                    universe.used = false;
                }
            }
        }
        result
    }
}

#[cfg(test)]
#[path = "../tests/sender.rs"]
mod tests;
