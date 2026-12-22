use super::*;
use std::cell::Cell;
use std::collections::VecDeque;
use std::time::Duration;
#[test]
fn accepted_prefixes_and_no_duplicate_retry() {
    for prefix in 0..=4 {
        let mut steps = VecDeque::from([Ok(prefix), Err(io::Error::other("failed"))]);
        let mut offsets = vec![];
        let now = Instant::now();
        let result = drive_batch(
            4,
            64,
            now + Duration::from_secs(1),
            || now,
            |offset, _| {
                offsets.push(offset);
                steps.pop_front().unwrap()
            },
            |_| Ok(()),
        );
        if prefix == 0 {
            assert!(result.is_err());
        } else {
            assert_eq!(result.unwrap(), prefix);
        }
        assert_eq!(
            offsets,
            if prefix == 0 || prefix == 4 {
                vec![0]
            } else {
                vec![0, prefix]
            }
        );
    }
}
#[test]
fn unreachable_receiver_is_reported_after_progress() {
    for kind in [
        io::ErrorKind::ConnectionRefused,
        io::ErrorKind::HostUnreachable,
        io::ErrorKind::NetworkUnreachable,
    ] {
        let mut steps = VecDeque::from([Ok(1), Err(io::Error::from(kind))]);
        let now = Instant::now();
        let result = drive_batch(
            4,
            64,
            now + Duration::from_secs(1),
            || now,
            |_, _| steps.pop_front().unwrap(),
            |_| Ok(()),
        );
        assert_eq!(result.unwrap_err().kind(), kind);
    }
}
#[test]
fn interrupted_would_block_and_readiness_deadline() {
    let now = Instant::now();
    let time = Cell::new(now);
    let waits = Cell::new(0);
    let mut steps = VecDeque::from([
        Err(io::Error::from(io::ErrorKind::Interrupted)),
        Err(io::Error::from(io::ErrorKind::WouldBlock)),
        Ok(1),
    ]);
    assert_eq!(
        drive_batch(
            1,
            64,
            now + Duration::from_secs(1),
            || time.get(),
            |_, _| steps.pop_front().unwrap(),
            |deadline| {
                waits.set(waits.get() + 1);
                assert_eq!(deadline, now + Duration::from_secs(1));
                Ok(())
            }
        )
        .unwrap(),
        1
    );
    assert_eq!(waits.get(), 1);
    let result = drive_batch(
        1,
        64,
        now + Duration::from_secs(1),
        || time.get(),
        |_, _| Err(io::Error::from(io::ErrorKind::WouldBlock)),
        |_| {
            time.set(now + Duration::from_secs(1));
            Ok(())
        },
    );
    assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
}
#[test]
fn impossible_short_udp_write_is_rejected() {
    assert_eq!(
        complete_datagram(2, 3).unwrap_err().kind(),
        io::ErrorKind::WriteZero
    );
    assert_eq!(complete_datagram(3, 3).unwrap(), 1);
}

#[test]
fn real_socket_backends_preserve_batch_payloads() {
    for (batched, connected) in [(false, false), (false, true), (true, false), (true, true)] {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        // This test drains only after the full burst. Account for kernel skb
        // overhead as well as payload bytes by requesting additional headroom.
        socket2::SockRef::from(&receiver)
            .set_recv_buffer_size(1024 * 1024)
            .unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        let destination = match receiver.local_addr().unwrap() {
            std::net::SocketAddr::V4(a) => a,
            _ => unreachable!(),
        };
        let payloads: Vec<_> = (0..130u8).map(|i| vec![i; 20]).collect();
        let packets: Vec<_> = payloads
            .iter()
            .map(|p| Datagram {
                bytes: p,
                destination,
            })
            .collect();
        let destinations = if connected {
            Destinations::Receiver(destination)
        } else {
            Destinations::Groups
        };
        let mut transport = SocketTransport::new(destinations, batched, 64).unwrap();
        let allocations = crate::buffer::test_allocation_count();
        assert_eq!(
            transport
                .send_batch(&packets, Instant::now() + Duration::from_secs(1))
                .unwrap(),
            130
        );
        assert_eq!(crate::buffer::test_allocation_count(), allocations);
        assert_eq!(
            transport.syscalls.get(),
            if batched && cfg!(target_os = "linux") {
                3
            } else {
                130
            }
        );
        assert_eq!(transport.readiness_waits.get(), 0);
        for i in 0..130u8 {
            let mut bytes = [0; 32];
            let n = receiver.recv(&mut bytes).unwrap();
            assert_eq!(&bytes[..n], &[i; 20]);
        }
        transport.close();
        assert!(
            transport
                .send_batch(&packets, Instant::now() + Duration::from_secs(1))
                .is_err()
        );
    }
}

#[test]
fn interrupted_readiness_retries_until_success_or_absolute_deadline() {
    let start = Instant::now();
    let ready = Cell::new(false);
    let waits = Cell::new(0);
    let accepted = drive_batch(
        1,
        64,
        start + Duration::from_secs(1),
        || start,
        |_, _| {
            if ready.get() {
                Ok(1)
            } else {
                Err(io::ErrorKind::WouldBlock.into())
            }
        },
        |deadline| {
            assert_eq!(deadline, start + Duration::from_secs(1));
            waits.set(waits.get() + 1);
            if waits.get() == 1 {
                Err(io::ErrorKind::Interrupted.into())
            } else {
                ready.set(true);
                Ok(())
            }
        },
    )
    .unwrap();
    assert_eq!(accepted, 1);
    assert_eq!(waits.get(), 2);
    for prefix in [0, 1] {
        let time = Cell::new(start);
        let waits = Cell::new(0);
        let mut progress = false;
        let result = drive_batch(
            2,
            64,
            start + Duration::from_secs(1),
            || time.get(),
            |offset, _| {
                assert_eq!(offset, if progress { prefix } else { 0 });
                if prefix > 0 && !progress {
                    progress = true;
                    Ok(prefix)
                } else {
                    Err(io::ErrorKind::WouldBlock.into())
                }
            },
            |deadline| {
                assert_eq!(deadline, start + Duration::from_secs(1));
                waits.set(waits.get() + 1);
                time.set(time.get() + Duration::from_millis(400));
                Err(io::ErrorKind::Interrupted.into())
            },
        );
        assert_eq!(waits.get(), 3);
        if prefix == 0 {
            assert_eq!(result.unwrap_err().kind(), io::ErrorKind::TimedOut);
        } else {
            assert_eq!(result.unwrap(), prefix);
        }
    }
}

fn ipv4(address: std::net::SocketAddr) -> SocketAddrV4 {
    match address {
        std::net::SocketAddr::V4(address) => address,
        std::net::SocketAddr::V6(_) => unreachable!(),
    }
}

/// Sends until the OS reports the closed port: the ICMP port-unreachable that
/// answers one send is reported by a later one.
fn refused(transport: &mut SocketTransport, packets: &[Datagram<'_>]) -> io::Error {
    for _ in 0..200 {
        match transport.send_batch(packets, Instant::now() + Duration::from_secs(1)) {
            Ok(_) => std::thread::sleep(Duration::from_millis(10)),
            Err(error) => return error,
        }
    }
    panic!("a closed receiver was never reported");
}

#[test]
fn closed_receiver_is_refused_and_a_receiver_bound_again_receives() {
    for batched in [false, true] {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let destination = ipv4(receiver.local_addr().unwrap());
        let mut transport =
            SocketTransport::new(Destinations::Receiver(destination), batched, 64).unwrap();
        let frame: Vec<_> = (0..3u8)
            .map(|i| Datagram {
                bytes: &[1, 2, 3][..=i as usize],
                destination,
            })
            .collect();
        let deadline = || Instant::now() + Duration::from_secs(1);
        assert_eq!(transport.send_batch(&frame, deadline()).unwrap(), 3);
        drop(receiver);

        let error = refused(&mut transport, &frame);
        assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused, "{error}");
        #[cfg(unix)]
        assert_eq!(error.raw_os_error(), Some(libc::ECONNREFUSED));

        // The report does not stick: a receiver bound again on the same port
        // receives the next send.
        let receiver = UdpSocket::bind(destination).unwrap();
        receiver
            .set_read_timeout(Some(Duration::from_secs(2)))
            .unwrap();
        assert_eq!(transport.send_batch(&frame, deadline()).unwrap(), 3);
        for expected in [&[1][..], &[1, 2], &[1, 2, 3]] {
            let mut bytes = [0; 8];
            let n = receiver.recv(&mut bytes).unwrap();
            assert_eq!(&bytes[..n], expected);
        }
    }
}

/// Reads until there are `count` datagrams, or a report.
fn answers(transport: &mut SocketTransport, count: usize) -> io::Result<Vec<Vec<u8>>> {
    let mut read = Vec::new();
    for _ in 0..200 {
        transport.receive(&mut |datagram| read.push(datagram.to_vec()))?;
        if read.len() >= count {
            break;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    Ok(read)
}

#[test]
fn one_read_takes_every_answer_that_is_waiting() {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let destination = ipv4(receiver.local_addr().unwrap());
    let mut transport = SocketTransport::new(Destinations::Receiver(destination), true, 4).unwrap();
    transport.send_frame(&[vec![1]], destination).unwrap();
    let (_, sender) = receiver.recv_from(&mut [0; 8]).unwrap();
    for number in 0..5 {
        receiver.send_to(&[number], sender).unwrap();
    }
    std::thread::sleep(Duration::from_millis(50));
    let mut read = Vec::new();
    transport
        .receive(&mut |datagram| read.push(datagram.to_vec()))
        .unwrap();
    assert_eq!(read, [[0], [1], [2], [3], [4]]);
}

#[test]
#[cfg(target_os = "linux")]
fn a_read_raises_the_report_that_the_last_batch_kept_once() {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let destination = ipv4(receiver.local_addr().unwrap());
    let mut transport = SocketTransport::new(Destinations::Receiver(destination), true, 4).unwrap();
    let kept = io::Error::from_raw_os_error(libc::EHOSTUNREACH);
    let socket = transport.receiver.as_ref().unwrap();
    socket.reported.set(Some(kept));
    let error = transport.receive(&mut |_| {}).unwrap_err();
    assert_eq!(error.raw_os_error(), Some(libc::EHOSTUNREACH));
    transport.receive(&mut |_| {}).unwrap();
}

#[test]
fn a_sender_that_reads_answers_gets_them_and_the_report_of_a_closed_port() {
    let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
    let destination = ipv4(receiver.local_addr().unwrap());
    let mut transport = SocketTransport::new(Destinations::Receiver(destination), true, 4).unwrap();
    // Nothing is read from a socket that has not connected: anybody may write to it.
    assert!(answers(&mut transport, 0).unwrap().is_empty());

    let frame = [vec![1], vec![2]];
    transport.send_frame(&frame, destination).unwrap();
    let (_, sender) = receiver.recv_from(&mut [0; 8]).unwrap();
    receiver.send_to(b"first", sender).unwrap();
    receiver.send_to(b"second", sender).unwrap();
    // A send in between takes none of them.
    transport.send_frame(&frame, destination).unwrap();
    assert_eq!(
        answers(&mut transport, 2).unwrap(),
        [b"first".to_vec(), b"second".to_vec()]
    );

    drop(receiver);
    transport.send_frame(&frame, destination).unwrap();
    let error = answers(&mut transport, 1).unwrap_err();
    assert_eq!(error.kind(), io::ErrorKind::ConnectionRefused, "{error}");

    // The report does not stick.
    let receiver = UdpSocket::bind(destination).unwrap();
    receiver
        .set_read_timeout(Some(Duration::from_secs(2)))
        .unwrap();
    assert!(answers(&mut transport, 0).unwrap().is_empty());
    transport.send_frame(&frame, destination).unwrap();
    assert_eq!(receiver.recv(&mut [0; 8]).unwrap(), 1);
}

#[test]
fn groups_socket_never_reports_a_closed_port() {
    for batched in [false, true] {
        let receiver = UdpSocket::bind("127.0.0.1:0").unwrap();
        let destination = ipv4(receiver.local_addr().unwrap());
        drop(receiver);
        let mut transport = SocketTransport::new(Destinations::Groups, batched, 64).unwrap();
        let packet = [Datagram {
            bytes: b"frame",
            destination,
        }];
        for _ in 0..20 {
            assert_eq!(
                transport
                    .send_batch(&packet, Instant::now() + Duration::from_secs(1))
                    .unwrap(),
                1
            );
            std::thread::sleep(Duration::from_millis(5));
        }
    }
}

/// The option also lets in errors and queues them, so only the one socket whose
/// reports are read has it.
#[cfg(target_os = "linux")]
#[test]
fn only_the_receiver_socket_asks_for_extended_errors() {
    use std::os::fd::AsRawFd;
    let extended_errors = |socket: &UdpSocket| {
        let mut value: libc::c_int = -1;
        let mut length = std::mem::size_of_val(&value) as libc::socklen_t;
        // SAFETY: value and length are live and describe each other.
        let result = unsafe {
            libc::getsockopt(
                socket.as_raw_fd(),
                libc::IPPROTO_IP,
                libc::IP_RECVERR,
                (&raw mut value).cast(),
                &mut length,
            )
        };
        assert_eq!(result, 0);
        value
    };
    let receiver = "127.0.0.1:5568".parse().unwrap();
    let both = SocketTransport::new(Destinations::ReceiverAndGroups(receiver), true, 64).unwrap();
    assert_eq!(extended_errors(&both.receiver.unwrap().socket), 1);
    assert_eq!(extended_errors(&both.groups.unwrap()), 0);
    let groups = SocketTransport::new(Destinations::Groups, true, 64).unwrap();
    assert_eq!(extended_errors(&groups.groups.unwrap()), 0);
}
