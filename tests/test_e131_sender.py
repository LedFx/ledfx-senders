from colors import CLOCK, captured, send_at, service_at
from library_e131_oracle import decode_packet

from led_protocols import E131Sender, SharedE131Sender
from led_protocols._sender import Host, Wire
from led_protocols.e131 import E131Layout


def test_capture_sequence_and_close() -> None:
    sender = captured(
        lambda: E131Sender("127.0.0.1", 171, universe_size=512, sync_universe=63999)
    )
    for first in range(257):
        sender.send(bytes([first % 256]) + bytes(512))
    packets = sender._engine.captures()
    data = [p for p, _ in packets if len(p) == 638]
    assert [p[111] for p in data[::2]] == list(range(256)) + [0]
    sync = [(p, d) for p, d in packets if len(p) == 49]
    assert len(sync) == 257
    assert [p[44] for p, _ in sync] == list(range(256)) + [0]
    assert [len(p) for p, _ in packets] == [638, 638, 49] * 257
    assert all(d == "127.0.0.1:5568" for _, d in sync)
    sender.close()
    assert sender.closed


import socket
import sys
import threading
from collections.abc import Callable
from concurrent.futures import ThreadPoolExecutor
from functools import partial
from ipaddress import IPv4Address, IPv6Address

import numpy as np
import pytest
from busy_engine import assert_waits_without_the_gil


def make_sender(leds: int = 1) -> E131Sender:
    CLOCK.now = 0.0
    return captured(
        lambda: E131Sender.multicast(leds, universe_size=1, sync_universe=63999)
    )


def test_refresh_discovery_coalescing_and_owned_snapshot() -> None:
    sender = make_sender()
    frame = bytearray([1, 2, 3])
    sender.send(frame)
    frame[:] = bytes([9, 9, 9])
    service_at(sender, 0)
    before = sender._engine.counters()
    service_at(sender, 0.79)
    assert sender._engine.counters() == before
    service_at(sender, 0.8)
    packets = sender._engine.captures()
    assert [p[126] for p, _ in packets if len(p) == 638] == [1, 2, 3] * 2
    service_at(sender, 100)
    added = sender._engine.captures()[len(packets) :]
    assert len(added) == 5
    assert added[0][1] == "239.255.250.214:5568"
    assert [len(p) for p, _ in added[1:]] == [638, 638, 638, 49]


def test_discovery_pagination() -> None:
    sender = make_sender(171)
    sender.send(bytes(513))
    start = len(sender._engine.captures())
    service_at(sender, 0)
    captures = sender._engine.captures()[start:]
    assert [len(p) for p, _ in captures] == [1144, 124]
    assert [p[118:120] for p, _ in captures] == [bytes([0, 1]), bytes([1, 1])]
    assert all(d == "239.255.250.214:5568" for _, d in captures)


def announced(sender: SharedE131Sender) -> list[int]:
    """The universes that its last announcement names."""
    packets = [p for p, d in sender._engine.captures() if d == "239.255.250.214:5568"]
    universes = packets[-1][120:]
    return [
        int.from_bytes(universes[i : i + 2], "big") for i in range(0, len(universes), 2)
    ]


@pytest.mark.parametrize(
    "sync,named", [(None, [5, 7]), (6, [5, 6, 7]), (7, [5, 7]), (63999, [5, 7, 63999])]
)
def test_the_announcement_names_every_universe_that_gets_packets(
    sync: int | None, named: list[int]
) -> None:
    sender = captured(lambda: SharedE131Sender("127.0.0.1", sync_universe=sync))
    lights = [sender.add(E131Layout(1, universe=u)) for u in (7, 5)]
    for light in lights:
        light.fill(bytes(3))
    sender.send()
    service_at(sender, 0)
    assert announced(sender) == named
    lights[0].remove()
    service_at(sender, 100)
    assert announced(sender) == [u for u in named if u != 7 or sync == 7]


def test_an_unchanged_picture_goes_out_three_times_and_then_when_it_is_due() -> None:
    sender = make_sender()
    for start, frame in ((0.0, bytes([1, 2, 3])), (0.1, bytes([1, 2, 4]))):
        went = [send_at(sender, frame, start + n / 100) for n in range(5)]
        assert went == [True, True, True, False, False]
    # A level that becomes the same byte is no change.
    assert not send_at(sender, np.array([1.2, 2.9, 4.1]), 0.2)
    # The last packet went out at 0.12.
    assert not send_at(sender, frame, 0.91)
    assert send_at(sender, frame, 0.93)
    assert not send_at(sender, frame, 1.72)
    service_at(sender, 1.74)
    assert not send_at(sender, frame, 1.75)
    data = [p for p, _ in sender._engine.captures() if len(p) == 638]
    assert [p[111] for p in data[::3]] == list(range(8))
    syncs = [p for p, _ in sender._engine.captures() if len(p) == 49]
    assert len(syncs) == 8


def test_service_now_counts_as_a_repeat() -> None:
    sender = make_sender()
    frame = bytes([1, 2, 3])
    assert send_at(sender, frame, 0)
    CLOCK.now = 0.1
    for _ in range(2):
        sender.service(now=True)
    assert not send_at(sender, frame, 0.2)
    sender.service(now=True)
    assert not send_at(sender, frame, 0.99)
    assert send_at(sender, frame, 1.01)
    assert send_at(sender, bytes(3), 1.02)
    data = [p for p, _ in sender._engine.captures() if len(p) == 638]
    assert [p[111] for p in data[::3]] == list(range(6))


def test_a_new_sender_shows_its_picture_again_after_the_old_one_went_dark() -> None:
    """Two senders of one universe, and a light that follows every packet."""
    CLOCK.now = 0.0
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as light:
        light.bind(("127.0.0.1", 0))
        light.settimeout(5)
        wire = Wire(receiver=f"127.0.0.1:{light.getsockname()[1]}", clock=CLOCK)

        def shows(packets: int) -> bytes:
            data = b""
            while packets:
                packet = light.recv(2048)
                if len(packet) == 638:
                    packets -= 1
                    if not packet[112] & 0x40:
                        data = packet[126:129]
            return data

        old, new = [
            captured(lambda: E131Sender("192.0.2.10", 1, universe=1), wire)
            for _ in range(2)
        ]
        old.send(b"old")
        assert [new.send(b"new") for _ in range(4)] == [True, True, True, False]
        assert shows(4) == b"new"
        old.close(blackout=True)
        assert shows(6) == bytes(3)
        assert not new.send(b"new")
        new.service(now=True)
        assert shows(1) == b"new"
        new.close()


def test_a_change_in_one_light_sends_the_picture_of_all() -> None:
    sender = captured(lambda: SharedE131Sender("127.0.0.1"))
    CLOCK.now = 0.0
    lights = [sender.add(E131Layout(1, universe=u)) for u in (1, 2)]
    for light in lights:
        light.fill(b"abc")
    assert [sender.send() for _ in range(4)] == [True, True, True, False]
    lights[1].fill(b"abd")
    assert [sender.send() for _ in range(4)] == [True, True, True, False]
    data = [p for p, _ in sender._engine.captures()]
    assert [p[114] for p in data] == [1, 2] * 6


def test_a_new_light_that_is_dark_changes_nothing_but_is_repeated() -> None:
    sender = captured(lambda: SharedE131Sender("127.0.0.1"))
    CLOCK.now = 0.0
    sender.add(E131Layout(1)).fill(b"abc")
    assert [sender.send() for _ in range(4)] == [True, True, True, False]
    sender.add(E131Layout(1, start_channel=4)).fill(bytes(3))
    assert not sender.send()
    before = len(sender._engine.captures())
    service_at(sender, 0.8)
    packets = [p for p, _ in sender._engine.captures()[before:] if len(p) == 638]
    assert [p[126:132] for p in packets] == [b"abc" + bytes(3)]


def test_close_blackout_and_termination_and_unused() -> None:
    sender = make_sender()
    sender.close()
    assert sender._engine.captures() == []
    service_at(sender, 100)
    with pytest.raises(RuntimeError):
        sender.send(bytes(3))
    sender = make_sender()
    sender.send(bytes([4, 5, 6]))
    start = len(sender._engine.captures())
    sender.close(blackout=True)
    packets = sender._engine.captures()[start:]
    assert len(packets) == 21
    assert all(p[126:] == bytes(512) for p, _ in packets if len(p) == 638)
    assert [p[112] for p, _ in packets if len(p) == 638] == [0] * 9 + [64] * 9
    sender.close()
    assert len(sender._engine.captures()) == start + 21


@pytest.mark.parametrize("backend", ["portable", "batched"])
def test_real_loopback_all_packets_use_same_state_machine(backend: str) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        receiver.settimeout(2)
        sender = captured(
            lambda: E131Sender.multicast(1, universe_size=1, sync_universe=63999),
            Wire(backend=backend, receiver=f"127.0.0.1:{receiver.getsockname()[1]}"),
        )
        sender.send(bytes([1, 2, 3]))
        packets = [receiver.recv(2048) for _ in range(4)]
        assert [len(p) for p in packets] == [638, 638, 638, 49]
        assert [p[126] for p in packets[:3]] == [1, 2, 3]
        assert sender._engine.counters()[0] == 4
        service_at(sender, 0)
        packets.append(receiver.recv(2048))
        assert len(packets[-1]) == 128
        assert sender._engine.counters()[:2] == (5, sum(map(len, packets)))
        actual_backend = (
            "batched"
            if backend == "batched" and sys.platform == "linux"
            else "portable"
        )
        assert sender._engine.transport_info() == (
            actual_backend,
            64,
            5 if actual_backend == "portable" else 3,
            0,
        )
        sender.close()
        assert all(receiver.recv(2048)[112] == 64 for _ in range(9))


def test_concurrent_direct_native_send_service_close() -> None:
    sender = captured(lambda: E131Sender("127.0.0.1", 16667), Wire(mode="discard"))
    started = threading.Event()
    barrier = threading.Barrier(2)

    def send() -> None:
        barrier.wait()
        for i in range(100):
            try:
                sender._part.send(bytes(50001))
                if i == 10:
                    started.set()
            except RuntimeError:
                pass

    def service() -> None:
        barrier.wait()
        for i in range(100):
            sender._engine.service()

    def close() -> None:
        assert started.wait(5)
        sender.close()

    with ThreadPoolExecutor(max_workers=3) as pool:
        futures = [pool.submit(send), pool.submit(service), pool.submit(close)]
        for future in futures:
            future.result(timeout=10)
    assert sender.closed


def test_invalid_frame_leaves_counters_and_banks_unchanged() -> None:
    import numpy as np

    sender = make_sender()
    sender.send(bytes([1, 2, 3]))
    counters = sender._engine.counters()
    committed = sender._engine.committed_copy()
    with pytest.raises(ValueError):
        sender.send(np.array([1, 2, float("nan")]))
    assert sender._engine.counters() == counters
    assert sender._engine.committed_copy() == committed


def test_real_multicast_production_sender() -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
        receiver.bind(("", 5568))
        receiver.settimeout(2)
        for group in ("239.255.0.1", "239.255.249.255", "239.255.250.214"):
            receiver.setsockopt(
                socket.IPPROTO_IP,
                socket.IP_ADD_MEMBERSHIP,
                socket.inet_aton(group) + socket.inet_aton("127.0.0.1"),
            )
        sender = E131Sender.multicast(1, sync_universe=63999)
        sender._engine._test_loopback_multicast()
        sender.send(bytes([12, 13, 14]))
        datagrams = [receiver.recvfrom(2048) for _ in range(2)]
        assert all(address[0] == "127.0.0.1" for _, address in datagrams)
        assert all(0 < address[1] != 5568 for _, address in datagrams)
        packets = [packet for packet, _ in datagrams]
        assert [len(p) for p in packets] == [638, 49]
        assert packets[0][126:129] == bytes([12, 13, 14])
        sender.service()
        assert len(receiver.recv(2048)) == 124
        sender.close()
        assert all(receiver.recv(2048)[112] == 64 for _ in range(3))


@pytest.mark.parametrize(
    "mode,backend,batch_size,override_destination",
    [
        ("bogus", "batched", 64, None),
        ("capture", "bogus", 64, None),
        ("capture", "batched", 0, None),
        ("capture", "batched", 64, "192.0.2.1:5568"),
    ],
)
def test_internal_factory_rejects_invalid_backend_configuration(
    mode: str,
    backend: str,
    batch_size: int,
    override_destination: str | None,
) -> None:
    with pytest.raises(ValueError):
        captured(
            lambda: E131Sender.multicast(1),
            Wire(
                mode=mode,
                backend=backend,
                batch_size=batch_size,
                receiver=override_destination,
            ),
        )


def test_discovery_exact_ten_second_boundary() -> None:
    sender = make_sender()
    sender.send(bytes(3))
    service_at(sender, 0)
    service_at(sender, 9.999)
    assert sum(d == "239.255.250.214:5568" for _, d in sender._engine.captures()) == 1
    service_at(sender, 10)
    assert sum(d == "239.255.250.214:5568" for _, d in sender._engine.captures()) == 2


@pytest.mark.parametrize("callback", ["export", "release"])
@pytest.mark.parametrize("wrapped", [False, True])
@pytest.mark.skipif(
    sys.version_info < (3, 12),
    reason="PEP 688 Python buffer exporters require Python 3.12",
)
def test_buffer_protocol_reentrancy_under_subprocess_watchdog(
    callback: str,
    wrapped: bool,
) -> None:
    import subprocess
    import textwrap

    script = textwrap.dedent("""
        import sys
        from led_protocols import E131Sender
        from led_protocols._sender import Wire, _on_wire
        callback, wrapped = sys.argv[1:]
        events = []
        with _on_wire(Wire(mode='capture')):
            sender = E131Sender.multicast(1)
        native = sender._engine
        def update(frame): sender._part.send(frame)
        def inspect(): return native.closed, native.committed_copy()
        class Exporter:
            def __buffer__(self, flags):
                events.append('export')
                if callback == 'export':
                    inspect()
                    update(bytes([4, 5, 6]))
                return memoryview(bytes([1, 2, 3]))
            def __release_buffer__(self, buffer):
                events.append('release')
                if callback == 'release':
                    inspect()
                    update(bytes([7, 8, 9]))
        exporter = Exporter()
        if wrapped == 'True':
            view = memoryview(exporter)
            update(view)
            view.release()
        else:
            update(exporter)
        assert events == ['export', 'release'], events
        expected = [4, 1] if callback == 'export' else [1, 7]
        assert [p[126] for p, _ in native.captures() if len(p) == 638] == expected
        assert native.committed_copy()[0][126] == expected[-1]
    """)
    result = subprocess.run(
        [sys.executable, "-c", script, callback, str(wrapped)],
        capture_output=True,
        check=False,
        text=True,
        timeout=5,
    )
    assert result.returncode == 0, result.stderr


@pytest.mark.parametrize("failure", ["count", "float", "closed"])
@pytest.mark.skipif(
    sys.version_info < (3, 12),
    reason="PEP 688 Python buffer exporters require Python 3.12",
)
def test_buffer_release_reentrancy_on_native_errors(failure: str) -> None:
    import subprocess
    import textwrap

    script = textwrap.dedent("""
        import sys
        from array import array
        from led_protocols import E131Sender
        from led_protocols._sender import Wire, _on_wire
        failure = sys.argv[1]
        events = []
        with _on_wire(Wire(mode='capture')):
            sender = E131Sender.multicast(1)
        native = sender._engine
        def update(frame): sender._part.send(frame)
        def inspect(): return native.closed, native.committed_copy()
        if failure == 'closed': native.close(False)
        class Exporter:
            def __buffer__(self, flags):
                events.append('export')
                inspect()
                data = array('d', [1, 2, float('nan')]) if failure == 'float' else bytes(2)
                return memoryview(data)
            def __release_buffer__(self, buffer):
                inspect()
                events.append('release')
        try:
            update(Exporter())
        except (OSError, RuntimeError, ValueError, BufferError):
            pass
        else:
            raise AssertionError('invalid input unexpectedly accepted')
        assert events == ['export','release'], events
    """)
    result = subprocess.run(
        [sys.executable, "-c", script, failure],
        capture_output=True,
        check=False,
        text=True,
        timeout=5,
    )
    assert result.returncode == 0, result.stderr


def test_service_before_first_complete_frame_is_idle() -> None:
    sender = make_sender()
    service_at(sender, 0)
    service_at(sender, 100)
    assert sender._engine.captures() == []
    assert sender._engine.counters() == (0, 0, 0)
    sender.send(bytes([1, 2, 3]))
    assert [len(p) for p, _ in sender._engine.captures()] == [638, 638, 638, 49]
    service_at(sender, 100)
    captures = sender._engine.captures()
    assert captures[4][1] == "239.255.250.214:5568"


@pytest.mark.parametrize("operation", ["send", "service", "close"])
def test_contended_native_calls_allow_python_progress(operation: str) -> None:
    sender = make_sender()
    engine = sender._engine
    frame = bytes([4, 5, 6])
    sender._part.send(frame)
    before = engine.counters()
    calls = {
        "send": lambda: sender._part.send(frame),
        "service": lambda: service_at(sender, 1.0),
        "close": lambda: engine.close(False),
    }
    try:
        assert_waits_without_the_gil(engine._test_hold_lock, calls[operation])
        assert engine.counters()[0] > before[0]
        assert engine.closed == (operation == "close")
        if operation != "close":
            assert [p[126] for p in engine.committed_copy()] == [4, 5, 6]
    finally:
        sender.close()


@pytest.mark.parametrize("destination", ["127.0.0.1", IPv4Address("127.0.0.1")])
def test_unicast_sends_every_universe_to_its_receiver(
    destination: str | IPv4Address,
) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        receiver.settimeout(2)
        sender = E131Sender(
            destination,
            1,
            universe_size=1,
            sync_universe=63999,
            port=int(receiver.getsockname()[1]),
        )
        # Discovery still goes to its group: keep it on loopback.
        sender._engine._test_loopback_multicast()
        sender.send(bytes([1, 2, 3]))
        packets = [receiver.recv(2048) for _ in range(4)]
        assert [len(p) for p in packets] == [638, 638, 638, 49]
        assert [p[126] for p in packets[:3]] == [1, 2, 3]
        sender.close()


def test_multicast_sends_each_universe_to_its_derived_group() -> None:
    sender = captured(
        lambda: E131Sender.multicast(
            1, universe=255, universe_size=1, sync_universe=63999
        )
    )
    sender.send(bytes([1, 2, 3]))
    assert [d for _, d in sender._engine.captures()] == [
        "239.255.0.255:5568",
        "239.255.1.0:5568",
        "239.255.1.1:5568",
        "239.255.249.255:5568",
    ]
    sender.close()


def test_unicast_capture_addresses_the_receiver_and_port() -> None:
    sender = captured(
        lambda: E131Sender(
            IPv4Address("192.0.2.1"), 1, universe_size=1, port=6000, sync_universe=63999
        )
    )
    sender.send(bytes([1, 2, 3]))
    assert [d for _, d in sender._engine.captures()] == [
        "192.0.2.1:6000",
        "192.0.2.1:6000",
        "192.0.2.1:6000",
        "192.0.2.1:6000",
    ]
    sender.close()


def test_multicast_sync_goes_to_its_sync_universes_group() -> None:
    sender = captured(
        lambda: E131Sender.multicast(1, universe_size=3, sync_universe=1000)
    )
    sender.send(bytes([1, 2, 3]))
    assert [d for _, d in sender._engine.captures()] == [
        "239.255.0.1:5568",
        "239.255.3.232:5568",
    ]
    sender.close()


@pytest.mark.parametrize(
    "make",
    [
        partial(E131Sender, "192.0.2.1"),
        partial(E131Sender, "192.0.2.255", broadcast=True),
        E131Sender.multicast,
    ],
    ids=["unicast", "broadcast", "multicast"],
)
def test_without_a_sync_universe_there_is_no_sync(
    make: Callable[..., E131Sender],
) -> None:
    sender = captured(lambda: make(1, universe_size=1))
    send_at(sender, bytes([1, 2, 3]), 0.0)
    service_at(sender, 1.0)  # discovery, and the frame again
    sender.close(blackout=True)
    frames = [decode_packet(p) for p, _ in sender._engine.captures()]
    assert [f["kind"] for f in frames[:7]] == ["data"] * 3 + ["discovery"] + [
        "data"
    ] * 3
    assert "sync" not in [f["kind"] for f in frames]
    data = [p for p, _ in sender._engine.captures() if len(p) == 638]
    assert {p[109:111] for p in data} == {bytes(2)}
    # Force_Synchronization in the two pictures and the three dark ones, and then the three
    # times three packets that end the streams.
    assert [p[112] for p in data] == [0x20] * 15 + [0x40] * 9


@pytest.mark.parametrize(
    "host",
    [
        "multicast",
        "239.255.0.1",
        IPv4Address("239.255.0.1"),
        IPv6Address("ff02::1"),
    ],
)
def test_a_group_is_no_host(host: Host) -> None:
    for make, name in (
        (E131Sender, "E131Sender"),
        (SharedE131Sender, "SharedE131Sender"),
    ):
        with pytest.raises(ValueError, match=rf" use {name}\.multicast\(\)$"):
            make(host, *[10] * (make is E131Sender))


def test_repr_of_a_multicast_sender() -> None:
    assert repr(E131Sender.multicast(10)) == "E131Sender.multicast(10 LEDs)"
    shared = SharedE131Sender.multicast()
    assert repr(shared) == "SharedE131Sender.multicast(0 lights)"
    shared.add_universe(1)
    assert repr(shared) == "SharedE131Sender.multicast(1 light)"


@pytest.mark.parametrize("port", [0, 65536, True])
def test_unicast_rejects_an_invalid_port(port: int) -> None:
    with pytest.raises((TypeError, ValueError)):
        E131Sender("127.0.0.1", 1, port=port)
