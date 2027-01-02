"""Literal OSC/realtime wire and original numeric state contracts."""

import struct
import time
from collections.abc import Callable
from ipaddress import IPv4Address
from typing import get_args

import numpy as np
import pytest
from busy_engine import assert_waits_without_the_gil
from colors import CLOCK, captured, send_at

from led_protocols import OSCSender, UDPRealtimeSender
from led_protocols._sender import Wire, _on_wire
from led_protocols.osc import OSCArguments
from led_protocols.udp_realtime import PacketType

MODES: tuple[OSCArguments, ...] = get_args(OSCArguments)


def osc(
    arguments: OSCArguments = "one",
    pixels: int = 2,
    keepalive_interval: float | None = None,
) -> OSCSender:
    return captured(
        lambda: OSCSender(
            "127.0.0.1",
            pixels,
            "/test/{address:04d}",
            first_address=7,
            arguments=arguments,
            keepalive_interval=keepalive_interval,
        )
    )


def realtime(
    packet_type: PacketType = "DRGB",
    pixels: int = 2,
    skip_unchanged: bool = True,
    keepalive_interval: float = 0.975,
) -> UDPRealtimeSender:
    return captured(
        lambda: UDPRealtimeSender(
            "127.0.0.1",
            pixels,
            packet_type=packet_type,
            keepalive_interval=keepalive_interval,
            skip_unchanged=skip_unchanged,
        )
    )


def string(data: bytes, offset: int) -> tuple[str, int]:
    end = data.index(0, offset)
    boundary = (end + 4) & ~3
    assert data[end:boundary] == bytes(boundary - end)
    return data[offset:end].decode(), boundary


def decode(data: bytes) -> tuple[str, str, tuple[float, ...]]:
    path, offset = string(data, 0)
    tags, offset = string(data, offset)
    assert tags.startswith(",") and set(tags[1:]) <= set("[]f")
    assert len(data) - offset == tags.count("f") * 4
    return path, tags, struct.unpack(f">{tags.count('f')}f", data[offset:])


def osc_level(value: float | np.generic) -> float:
    """What goes out for a level: 0 to 1, as a float of 32 bits."""
    return struct.unpack(">f", struct.pack(">f", min(255, max(0, int(value))) / 255))[0]


@pytest.mark.parametrize("mode", MODES)
def test_osc_literal_wire_and_duplicate(mode: OSCArguments) -> None:
    sender = osc(mode)
    values = np.array([[-255.9, -0.9, 1.9], [256.9, 510.9, 7.9]])
    send_at(sender, values, 0)
    packets = [decode(p) for p, _ in sender._engine.captures()]
    width = 1 if mode == "three_addresses" else 6 if mode == "all" else 3
    tags = (
        "," + "[fff]" * 2
        if mode == "all"
        else {
            "one": ",[fff]",
            "three": ",fff",
            "three_addresses": ",f",
        }[mode]
    )
    expected = tuple(
        struct.unpack(">6f", struct.pack(">6f", 0, 0, 1 / 255, 1, 1, 7 / 255))
    )
    assert packets == [
        (f"/test/{7 + i:04d}", tags, expected[i * width : (i + 1) * width])
        for i in range(6 // width)
    ]
    send_at(sender, values.copy(), 1)
    assert len(sender._engine.captures()) == len(packets)
    values[0, 0] += 0.1
    send_at(sender, values, 2)
    assert len(sender._engine.captures()) == len(packets) * 2


@pytest.mark.parametrize("kind", ["float32", "float64", "longdouble", ">f8"])
def test_invalid_osc_is_atomic(kind: str) -> None:
    sender = osc()
    send_at(sender, np.ones((2, 3)), 0)
    before = sender._engine.counters(), sender._engine.committed_copy()
    data = np.ones((2, 3), dtype=kind)
    data[-1, -1] = np.nan
    with pytest.raises(ValueError):
        send_at(sender, data, 1)
    assert (sender._engine.counters(), sender._engine.committed_copy()) == before


@pytest.mark.parametrize("protocol", ["osc", "realtime"])
def test_original_precision_and_no_alias(protocol: str) -> None:
    sender = osc(pixels=1) if protocol == "osc" else realtime(pixels=1)
    data = np.array([[1.1, 2.2, 3.3]])
    send_at(sender, data, 0)
    data[0, 0] = 1.2
    send_at(sender, data, 0.1)
    assert len(sender._engine.captures()) == 2
    send_at(sender, data.astype(np.longdouble), 0.2)
    assert len(sender._engine.captures()) == 2
    if np.finfo(np.longdouble).nmant > 52:
        rare = data.astype(np.longdouble)
        rare[0, 0] = np.nextafter(rare[0, 0], np.longdouble(2))
        send_at(sender, rare, 0.3)
        assert len(sender._engine.captures()) == 3


@pytest.mark.parametrize("mode", MODES)
def test_osc_repeats_an_unchanged_frame_once_per_interval(mode: OSCArguments) -> None:
    sender = osc(mode, keepalive_interval=2.0)
    frame = np.array([[1.5, 2.0, 3.0], [4.0, 5.0, 6.0]])
    send_at(sender, frame, 10)
    first = [p for p, _ in sender._engine.captures()]
    send_at(sender, frame, 11.999)
    assert [p for p, _ in sender._engine.captures()] == first
    send_at(sender, frame, 12)
    assert [p for p, _ in sender._engine.captures()] == first * 2
    # The next one is due an interval after the repeat.
    send_at(sender, frame, 13.999)
    assert [p for p, _ in sender._engine.captures()] == first * 2
    # Values equal across dtypes are a repeat too.
    send_at(sender, frame.astype(np.longdouble), 14.1)
    assert [p for p, _ in sender._engine.captures()] == first * 3


def test_a_changed_osc_frame_moves_the_next_repeat() -> None:
    sender = osc(pixels=1, keepalive_interval=2.0)
    send_at(sender, np.zeros((1, 3)), 0)
    send_at(sender, np.ones((1, 3)), 1.5)
    send_at(sender, np.ones((1, 3)), 3)
    assert len(sender._engine.captures()) == 2
    send_at(sender, np.ones((1, 3)), 3.6)
    assert len(sender._engine.captures()) == 3


def test_osc_never_repeats_without_an_interval() -> None:
    sender = osc(pixels=1)
    send_at(sender, np.ones((1, 3)), 0)
    send_at(sender, np.ones((1, 3)), 1e9)
    assert len(sender._engine.captures()) == 1


@pytest.mark.parametrize("interval", [-1.0, float("nan"), float("inf")])
def test_osc_refuses_an_impossible_interval(interval: float) -> None:
    with pytest.raises(ValueError, match="interval"):
        osc(keepalive_interval=interval)


def test_cross_dtype_equal_values_and_signed_zero() -> None:
    sender = osc(pixels=1)
    for dtype in [np.uint8, np.float32, np.float64, np.int64, np.longdouble]:
        sender.send(np.array([[0, 1, 2]], dtype=dtype))
    sender.send(np.array([[-0.0, 1, 2]]))
    assert len(sender._engine.captures()) == 1


def test_cross_dtype_distinct_large_integer_is_not_rounded() -> None:
    sender = realtime(pixels=1)
    send_at(sender, np.full((1, 3), 2**64 - 1, dtype=np.uint64), 0)
    send_at(sender, np.full((1, 3), 2**64, dtype=np.float64), 0.1)
    assert len(sender._engine.captures()) == 2


@pytest.mark.parametrize(
    "mode,pixels,kind,chunks",
    [
        ("DRGB", 486, 2, 1),
        ("DRGB", 487, 4, 2),
        ("WARLS", 255, 1, 1),
        ("WARLS", 256, 2, 1),
        ("DRGBW", 364, 3, 1),
        ("DRGBW", 365, 2, 1),
        ("DNRGB", 970, 4, 2),
        ("RGB (HyperHDR)", 500, -1, 1),
    ],
)
def test_realtime_caps_and_whole_frame_refresh(
    mode: PacketType, pixels: int, kind: int, chunks: int
) -> None:
    sender = realtime(mode, pixels)
    frame = np.full((pixels, 3), 42.9)
    send_at(sender, frame, 0)
    first = [p for p, _ in sender._engine.captures()]
    assert len(first) == chunks
    if kind != -1:
        assert all(p[:2] == bytes([kind, 2]) for p in first)
        # WLED on an ESP32 reads 1460 bytes of a datagram and drops the rest.
        assert max(len(p) for p in first) <= 1460
    if kind == 4:
        assert [int.from_bytes(p[2:4], "big") for p in first] == list(
            range(0, pixels, 485)
        )
        assert b"".join(p[4:] for p in first) == bytes([42]) * pixels * 3
    elif kind == 3:
        assert first[0][2:] == bytes([42, 42, 42, 0]) * pixels
    send_at(sender, frame, 0.974)
    assert len(sender._engine.captures()) == chunks
    send_at(sender, frame, 0.975)
    assert [p for p, _ in sender._engine.captures()] == first * 2


def test_hyperhdr_takes_no_more_than_500_leds() -> None:
    with pytest.raises(ValueError, match="at most 500 LEDs"):
        realtime("RGB (HyperHDR)", 501)


class WledLight:
    """The LEDs of a WLED light, as its wled00/udp.cpp sets them from WARLS and DRGB."""

    def __init__(self, pixels: int) -> None:
        self.leds = bytearray(pixels * 3)

    def receive(self, packet: bytes) -> None:
        if packet[0] == 1 and len(packet) > 5:
            for at in range(2, len(packet) - 3, 4):
                led = packet[at] * 3
                self.leds[led : led + 3] = packet[at + 1 : at + 4]
        elif packet[0] == 2 and len(packet) > 4:
            self.leds[: len(packet) - 2] = packet[2:]


WARLS_WHOLE = bytes([1, 2, 0, 1, 2, 3, 1, 4, 5, 6, 2, 70, 80, 90, 3, 10, 11, 12])
DRGB_WHOLE = bytes([2, 2, 1, 2, 3, 4, 5, 6, 70, 80, 90, 10, 11, 12])


@pytest.mark.parametrize(
    "mode,whole", [("WARLS", WARLS_WHOLE), ("adaptive_smallest", DRGB_WHOLE)]
)
def test_a_due_refresh_carries_every_led(mode: PacketType, whole: bytes) -> None:
    sender = realtime(mode, 4)
    frame = np.arange(1, 13, dtype=np.uint8).reshape(4, 3)
    send_at(sender, frame, 0)
    frame[2] = 70, 80, 90
    send_at(sender, frame, 0.1)
    send_at(sender, frame, 0.2)
    send_at(sender, frame, 5)
    send_at(sender, frame, 10)
    _, changed, *refreshes = [p for p, _ in sender._engine.captures()]
    assert changed == bytes([1, 2, 2, 70, 80, 90])
    assert refreshes == [whole, whole]
    restarted = WledLight(4)
    restarted.receive(refreshes[0])
    assert restarted.leds == frame.tobytes()
    # The next change is small again.
    frame[3] = 0
    send_at(sender, frame, 10.1)
    assert sender._engine.captures()[-1][0] == bytes([1, 2, 3, 0, 0, 0])


@pytest.mark.parametrize(
    "mode,whole", [("WARLS", WARLS_WHOLE), ("adaptive_smallest", DRGB_WHOLE)]
)
def test_sending_every_frame_carries_every_led_once_per_interval(
    mode: PacketType, whole: bytes
) -> None:
    sender = realtime(mode, 4, skip_unchanged=False)
    frame = np.arange(1, 13, dtype=np.uint8).reshape(4, 3)
    send_at(sender, frame, 0)
    frame[2] = 70, 80, 90
    # The interval runs from the last whole picture, not from the last packet.
    for now in (0.5, 0.9, 1.0, 1.1, 1.9, 2.0):
        send_at(sender, frame, now)
    renewal = bytes([1, 2])
    assert [p for p, _ in sender._engine.captures()][1:] == [
        bytes([1, 2, 2, 70, 80, 90]),
        renewal,
        whole,
        renewal,
        renewal,
        whole,
    ]


@pytest.mark.parametrize("skip_unchanged", [True, False])
@pytest.mark.parametrize("mode", ["WARLS", "adaptive_smallest"])
def test_a_changing_picture_carries_every_led_once_per_interval(
    mode: PacketType, skip_unchanged: bool
) -> None:
    sender = realtime(mode, 4, skip_unchanged)
    frame = np.arange(1, 13, dtype=np.uint8).reshape(4, 3)
    light = WledLight(4)
    sent = []
    for now in (0, 0.5, 0.9, 1.0, 1.5, 1.9, 2.0):
        # One LED changes in each frame. The light misses the change of LED 2.
        led = 2 if now == 0.5 else 3
        frame[led] += 100
        assert send_at(sender, frame, now) is True
        packet = sender._engine.captures()[-1][0]
        if now != 0.5:
            light.receive(packet)
        every_led = (
            bytes([1, 2]) + b"".join(bytes([i, *frame[i]]) for i in range(4))
            if mode == "WARLS"
            else bytes([2, 2]) + frame.tobytes()
        )
        only_changed = bytes([1, 2, led, *frame[led]])
        assert packet in (every_led, only_changed)
        sent.append("whole" if packet == every_led else "changed")
        assert (light.leds == frame.tobytes()) == (now not in (0.5, 0.9))
    # The interval of 0.975 runs from the last packet that had every LED.
    assert sent == [
        "whole",
        "changed",
        "changed",
        "whole",
        "changed",
        "changed",
        "whole",
    ]


def test_a_still_picture_is_left_out_for_an_interval_after_its_last_change() -> None:
    sender = realtime("WARLS")
    send_at(sender, bytes(6), 0)
    still = bytes([0, 0, 0, 7, 8, 9])
    assert send_at(sender, still, 0.5)
    # Every LED was last sent at 0, but the picture at 0.5.
    assert not send_at(sender, still, 1.0)
    assert not send_at(sender, still, 1.474)
    assert send_at(sender, still, 1.475)
    assert sender._engine.captures()[-1][0] == bytes([1, 2, 0, 0, 0, 0, 1, 7, 8, 9])


def test_adaptive_tie_and_original_delta() -> None:
    sender = realtime("adaptive_smallest", 4)
    data = np.zeros((4, 3))
    send_at(sender, data, 0)
    data[:3] = 0.1
    send_at(sender, data, 0.1)
    assert sender._engine.captures()[-1][0][0] == 2
    data[3] = 0.1
    send_at(sender, data, 0.2)
    assert sender._engine.captures()[-1][0] == bytes([1, 2, 3, 0, 0, 0])


@pytest.mark.parametrize("make", [osc, realtime])
def test_send_tells_whether_the_frame_was_sent(
    make: Callable[..., OSCSender | UDPRealtimeSender],
) -> None:
    sender = make(keepalive_interval=1.0)
    assert send_at(sender, bytes(6), 0) is True
    assert send_at(sender, bytes(6), 0.5) is False
    assert send_at(sender, np.zeros((2, 3)), 0.6) is False
    assert send_at(sender, bytes([0, 0, 0, 0, 0, 1]), 0.7) is True
    assert send_at(sender, bytes([0, 0, 0, 0, 0, 1]), 1.8) is True
    assert sender._engine.frame_counters() == (5, 2, 3)


def test_send_is_true_for_a_packet_without_leds() -> None:
    sender = realtime("WARLS", skip_unchanged=False)
    assert send_at(sender, bytes(6), 0) is True
    assert send_at(sender, bytes(6), 0.5) is True
    assert sender._engine.captures()[-1][0] == bytes([1, 2])


@pytest.mark.parametrize("make", [OSCSender, UDPRealtimeSender])
def test_without_a_test_the_time_is_that_of_the_computer(
    make: Callable[..., OSCSender | UDPRealtimeSender],
) -> None:
    for interval, repeated in ((0.001, True), (1000.0, False)):
        with _on_wire(Wire("capture")):
            sender = make("127.0.0.1", 2, keepalive_interval=interval)
        sender.send(bytes(6))
        time.sleep(0.01)
        assert sender.send(bytes(6)) is repeated
        time.sleep(0.01)
        sender.service()
        assert sender._engine.frame_counters()[2] == (3 if repeated else 1)


@pytest.mark.parametrize("protocol", ["osc", "realtime"])
@pytest.mark.parametrize("operation", ["send", "close"])
def test_contended_calls_release_gil(protocol: str, operation: str) -> None:
    sender = osc(pixels=1) if protocol == "osc" else realtime(pixels=1)
    # The first send imports a module, which lets the GIL go for a moment.
    sender.send(bytes(3))
    try:
        assert_waits_without_the_gil(
            sender._engine._test_hold_lock,
            lambda: sender.send(bytes(3)) if operation == "send" else sender.close(),
        )
        assert sender.closed == (operation == "close")
    finally:
        sender.close()


@pytest.mark.parametrize("protocol", ["osc", "realtime"])
@pytest.mark.parametrize(
    "dtype",
    ["float16", "float32", "float64", ">f8", "longdouble", "int16", "uint64", "bool"],
)
def test_strides_tails_and_numeric_reference(protocol: str, dtype: str) -> None:
    rng = np.random.default_rng(109)
    for pixels in range(1, 34):
        frame = rng.uniform(0, 1024, (pixels * 2, 3)).astype(dtype)[::2, ::-1]
        sender = osc(pixels=pixels) if protocol == "osc" else realtime(pixels=pixels)
        sender.send(frame)
        if protocol == "osc":
            wire = [v for p, _ in sender._engine.captures() for v in decode(p)[2]]
            assert wire == [osc_level(v) for v in frame.flat]
        else:
            assert sender._engine.captures()[0][0][2:] == bytes(
                min(255, int(v)) for v in frame.flat
            )


@pytest.mark.parametrize("protocol", ["osc", "realtime"])
def test_long_doubles_and_their_edges(protocol: str) -> None:
    kind = np.longdouble
    values = [
        kind(0),
        kind(-0.0),
        kind(1),
        np.nextafter(kind(1), kind(0)),
        np.nextafter(kind(1), kind(2)),
        kind(2) ** -100,
        np.nextafter(kind(0), kind(1)),
        kind(-2) ** 31,
        kind(2) ** 31,
    ]
    frame = np.array(values, dtype=kind).reshape(-1, 3)
    sender = osc(pixels=3) if protocol == "osc" else realtime(pixels=3)
    send_at(sender, frame, 0)
    send_at(sender, frame.copy(), 0.1)
    assert sender._engine.frame_counters() == (2, 1, 1)
    if protocol == "osc":
        assert [v for p, _ in sender._engine.captures() for v in decode(p)[2]] == [
            osc_level(v) for v in frame.flat
        ]
    else:
        assert sender._engine.captures()[0][0][2:] == bytes(
            min(255, max(0, int(v))) for v in frame.flat
        )


def test_udp_ceilings_and_invalid_configuration() -> None:
    # Actual padded path length is part of the UDP ceiling.
    good = captured(lambda: OSCSender("127.0.0.1", 3852, "/x", arguments="all"))
    good.send(bytes(3852 * 3))
    assert len(good._engine.captures()[0][0]) <= 65507
    with pytest.raises(ValueError, match="ceiling"):
        OSCSender("127.0.0.1", 3853, "/x", arguments="all")
    for path in ["bad", "/bad\0"]:
        with pytest.raises(ValueError, match="invalid OSC address"):
            OSCSender("127.0.0.1", 1, path)
    with pytest.raises(ValueError, match="pixel_count"):
        UDPRealtimeSender("127.0.0.1", 65537)


def test_a_wrong_setting_is_named() -> None:
    make_osc: Callable[..., OSCSender] = OSCSender
    make_realtime: Callable[..., UDPRealtimeSender] = UDPRealtimeSender
    for make, settings, message in (
        (make_osc, {"arguments": "All_To_One"}, "arguments must be one of 'one', "),
        (make_osc, {"first_address": -1}, "first_address must be between 0 and"),
        (make_realtime, {"packet_type": "drgb"}, "packet_type must be one of 'DRGB'"),
        (make_realtime, {"timeout": 0}, "timeout must be between 1 and 255"),
        (make_realtime, {"color_order": "RGBW"}, "color_order must be one of 'RGB'"),
        (make_realtime, {"white_mode": "None"}, "white_mode must be one of 'zero'"),
    ):
        with pytest.raises(ValueError, match=message):
            make("127.0.0.1", 1, **settings)


@pytest.mark.parametrize("protocol", ["osc", "realtime"])
@pytest.mark.parametrize("failure", ["size", "numeric", "closed"])
def test_reentrant_exporter_cleanup(protocol: str, failure: str) -> None:
    import subprocess
    import sys

    if sys.version_info < (3, 12):
        pytest.skip("PEP688 requires Python3.12")
    script = """
import sys
from array import array
from led_protocols import OSCSender, UDPRealtimeSender
protocol,failure=sys.argv[1:]
from led_protocols._sender import Wire,_on_wire
with _on_wire(Wire('capture')):
    sender=OSCSender('127.0.0.1',1) if protocol=='osc' else UDPRealtimeSender('127.0.0.1',1)
events=[]
if failure=='closed':sender.close()
class Exporter:
    def __buffer__(self, flags):
        assert sender._engine.closed == (failure=='closed')
        events.append('export')
        return memoryview(array('d',[1,2,float('nan')]) if failure=='numeric' else bytes(2))
    def __release_buffer__(self, view):
        sender._engine.counters()
        events.append('release')
try:sender._engine.send(Exporter())
except (ValueError,RuntimeError,BufferError):pass
else:raise AssertionError('invalid accepted')
assert events==['export','release'],events
"""
    subprocess.run(
        [sys.executable, "-I", "-c", script, protocol, failure], check=True, timeout=10
    )


@pytest.mark.parametrize("protocol", ["osc", "realtime"])
@pytest.mark.parametrize("backend", ["portable", "batched"])
@pytest.mark.parametrize("typed", [False, True], ids=["str", "typed"])
def test_real_owned_loopback_and_closed_sender(
    protocol: str, backend: str, typed: bool
) -> None:
    import socket

    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        receiver.settimeout(1)
        port = int(receiver.getsockname()[1])
        target = (IPv4Address("127.0.0.1"), port) if typed else f"127.0.0.1:{port}"
        sender = captured(
            lambda: (
                OSCSender("192.0.2.1", 2, "/bench/{address}")
                if protocol == "osc"
                else UDPRealtimeSender("192.0.2.1", 486, timeout=1)
            ),
            Wire(backend=backend, receiver=target),
        )
        frame = bytes([42]) * 3 * sender.pixel_count
        sender.send(frame)
        first = receiver.recvfrom(65535)
        second = receiver.recvfrom(65535)
        assert first[1] == second[1] and first[1][1] != receiver.getsockname()[1]
        if protocol == "osc":
            assert (
                decode(first[0])[0] == "/bench/0" and decode(second[0])[0] == "/bench/1"
            )
        else:
            assert first[0][:4] == bytes([4, 1, 0, 0]) and second[0] == bytes(
                [4, 1, 1, 229, 42, 42, 42]
            )
        sender.close()
        sender.close()
        with pytest.raises(RuntimeError):
            sender.send(frame)


def test_the_last_packet_of_the_most_leds_names_its_first() -> None:
    sender = realtime("DNRGB", 65536)
    sender.send(bytes(65536 * 3))
    packets = sender._engine.captures()
    assert len(packets) == 136 and packets[-1][0][2:4] == (65475).to_bytes(2, "big")


def test_service_sends_every_led_where_a_frame_has_only_changes() -> None:
    sender = realtime("WARLS")
    send_at(sender, bytes(6), 0)
    send_at(sender, bytes([0, 0, 0, 7, 8, 9]), 0.5)
    CLOCK.now = 1.279
    sender.service()
    assert len(sender._engine.captures()) == 2
    CLOCK.now = 1.281
    sender.service()
    assert sender._engine.captures()[-1][0] == bytes([1, 2, 0, 0, 0, 0, 1, 7, 8, 9])
    # As after a frame: the next repeat is an interval later.
    assert not send_at(sender, bytes([0, 0, 0, 7, 8, 9]), 2.0)


def test_service_now_sends_every_led_where_a_frame_has_only_changes() -> None:
    sender = realtime("WARLS")
    send_at(sender, bytes(6), 0)
    send_at(sender, bytes([0, 0, 0, 7, 8, 9]), 0.5)
    sender.service(now=True)
    assert len(sender._engine.captures()) == 3
    assert sender._engine.captures()[-1][0] == bytes([1, 2, 0, 0, 0, 0, 1, 7, 8, 9])
    # The next frame has only its changes again.
    send_at(sender, bytes([1, 0, 0, 7, 8, 9]), 0.6)
    assert sender._engine.captures()[-1][0] == bytes([1, 2, 0, 1, 0, 0])


def test_service_never_repeats_without_an_interval() -> None:
    sender = osc()
    assert sender.service_interval is None
    send_at(sender, bytes(6), 0)
    CLOCK.now = 1e9
    sender.service()
    assert len(sender._engine.captures()) == 2
    sender.service(now=True)
    assert len(sender._engine.captures()) == 4


@pytest.mark.parametrize(
    "packet_type,timeout,interval",
    [("DNRGB", 2, 2 / 3), ("WARLS", 255, 85), ("RGB (HyperHDR)", 60, 2.5 / 3)],
)
def test_the_service_comes_in_time_for_the_timeout(
    packet_type: PacketType, timeout: int, interval: float
) -> None:
    sender = UDPRealtimeSender("127.0.0.1", 1, packet_type=packet_type, timeout=timeout)
    assert sender.service_interval == interval
    sender = UDPRealtimeSender("127.0.0.1", 1, keepalive_interval=0.3)
    assert sender.service_interval == 0.3
