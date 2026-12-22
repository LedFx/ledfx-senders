"""Twinkly's real-time datagrams, its limits, the token and UDP ownership.

The expected bytes follow the published description
(https://xled-docs.readthedocs.io/en/latest/protocol_details.html). The version 3
sizes and header are also those of a captured 750 LED tree, and the RGBW order
that of a traced 250 LED string (https://github.com/scrool/xled/issues/51).
"""

import faulthandler
import socket
import sys
import threading
from concurrent.futures import ThreadPoolExecutor
from ipaddress import IPv4Address

import numpy as np
import pytest
from numpy.typing import NDArray

from ledfx_senders import TwinklySender, _native

TOKEN = bytes.fromhex("a1a2a3a4a5a6a7a8")
OTHER_TOKEN = bytes.fromhex("b1b2b3b4b5b6b7b8")
RGB = (0, 1, 2)
WRGB = (3, 0, 1, 2)


def strip(
    version: int, leds: int, channel_order: tuple[int, ...] = RGB
) -> TwinklySender:
    """A sender whose every LED shows the pixel of its own number."""
    return TwinklySender._test_sender(
        version=version,
        token=TOKEN,
        pixel_count=leds,
        source_pixels=tuple(range(leds)),
        channel_order=channel_order,
    )


def packets(sender: TwinklySender) -> list[bytes]:
    return [packet for packet, _ in sender._engine.captures()]


def numbered(pixels: int, channels: int) -> NDArray[np.uint8]:
    """A frame in which neighbouring channels and pixels differ."""
    return (
        (np.arange(pixels * channels) * 7 % 251).astype(np.uint8).reshape(-1, channels)
    )


@pytest.mark.parametrize(
    ("version", "expected"),
    [
        (1, "01 a1a2a3a4a5a6a7a8 02 112233 445566"),
        (2, "02 a1a2a3a4a5a6a7a8 00 112233 445566"),
        (3, "03 a1a2a3a4a5a6a7a8 0000 00 112233 445566"),
    ],
)
def test_the_documented_datagram_of_each_version(version: int, expected: str) -> None:
    sender = strip(version, 2)
    sender.send(bytes.fromhex("112233445566"))
    assert packets(sender) == [bytes.fromhex(expected)]


def test_white_goes_out_first() -> None:
    sender = strip(3, 3, WRGB)
    # A white, a red and a mixed pixel, as R, G, B, W.
    sender.send(np.array([[0, 0, 0, 255], [255, 0, 0, 0], [1, 2, 3, 4]], np.uint8))
    assert packets(sender)[0][12:] == bytes.fromhex("ff000000 00ff0000 04010203")


@pytest.mark.parametrize(
    ("leds", "channel_order", "sizes"),
    [
        (750, RGB, [912, 912, 462]),
        (250, WRGB, [912, 112]),
        (300, RGB, [912]),
        (301, RGB, [912, 15]),
        (225, WRGB, [912]),
        (1200, WRGB, [912] * 5 + [312]),
    ],
)
def test_a_version_3_frame_is_cut_into_numbered_fragments(
    leds: int, channel_order: tuple[int, ...], sizes: list[int]
) -> None:
    sender = strip(3, leds, channel_order)
    frame = numbered(leds, len(channel_order))
    sender.send(frame)
    sent = packets(sender)
    assert [len(packet) for packet in sent] == sizes
    assert [packet[:12] for packet in sent] == [
        b"\x03" + TOKEN + bytes([0, 0, i]) for i in range(len(sizes))
    ]
    assert b"".join(packet[12:] for packet in sent) == frame[:, channel_order].tobytes()


def test_the_last_fragment_number_a_byte_can_hold() -> None:
    sender = strip(3, 76800)
    sender.send(bytes(76800 * 3))
    sent = packets(sender)
    assert len(sent) == 256
    assert sent[-1][9:12] == bytes([0, 0, 255])


@pytest.mark.parametrize("channel_order", [RGB, WRGB])
def test_leds_take_their_own_pixel_which_may_repeat_or_be_skipped(
    channel_order: tuple[int, ...],
) -> None:
    source_pixels = tuple(led * 389 % 1000 // 2 for led in range(700))
    assert len(set(source_pixels)) < 700
    assert not set(range(1024)) <= set(source_pixels)
    sender = TwinklySender._test_sender(
        version=3,
        token=TOKEN,
        pixel_count=1024,
        source_pixels=source_pixels,
        channel_order=channel_order,
    )
    frame = numbered(1024, len(channel_order))
    sender.send(frame)
    expected = frame[list(source_pixels)][:, channel_order].tobytes()
    assert b"".join(packet[12:] for packet in packets(sender)) == expected


@pytest.mark.parametrize(
    "dtype", [np.uint8, np.int64, np.float16, np.float32, np.float64, np.longdouble]
)
def test_levels_clamp_then_truncate(dtype: type[np.number]) -> None:
    sender = strip(3, 1)
    sender.send(np.array([[0, 254.9, 255]]).astype(dtype))
    assert packets(sender)[0][12:] == bytes([0, 254, 255])
    if np.dtype(dtype).kind != "u":
        sender.send(np.array([[-7, 300, 12]]).astype(dtype))
        assert packets(sender)[1][12:] == bytes([0, 255, 12])


def test_a_strided_frame_is_sent_as_it_reads() -> None:
    sender = strip(3, 4)
    frame = numbered(8, 3)[::-2]
    sender.send(frame)
    assert packets(sender)[0][12:] == frame.tobytes()


def test_an_invalid_frame_sends_nothing() -> None:
    sender = strip(3, 2)
    for frame in (
        np.array([[1, 2, 3], [4, 5, np.nan]]),
        np.array([[1, 2, 3], [4, np.inf, 6]], np.float32),
        np.zeros((1, 3)),
        np.zeros((3, 3)),
        np.zeros((2, 4)),
        np.zeros(6),
        bytes(5),
        bytes(3),
    ):
        with pytest.raises(ValueError):
            sender.send(frame)
    assert packets(sender) == []


def test_a_new_token_counts_from_the_next_frame() -> None:
    sender = strip(3, 301)
    sender.send(bytes(903))
    sender.set_token(OTHER_TOKEN)
    sender.send(bytes(903))
    assert [packet[1:9] for packet in packets(sender)] == [
        TOKEN,
        TOKEN,
        OTHER_TOKEN,
        OTHER_TOKEN,
    ]


@pytest.mark.parametrize(
    "token", [b"", b"short", bytes(9), "a1a2a3a4", bytearray(8), None]
)
def test_a_wrong_token_is_refused_and_the_old_one_stays(token: object) -> None:
    sender = strip(1, 1)
    with pytest.raises((TypeError, ValueError)):
        sender.set_token(token)  # type: ignore[arg-type]
    sender.send(bytes(3))
    assert packets(sender)[0][1:9] == TOKEN


def test_the_token_stands_in_no_repr_and_no_error() -> None:
    secret = b"SeCrEt!"
    sender = strip(3, 1)
    with pytest.raises(ValueError) as refused:
        sender.set_token(secret)
    with pytest.raises(ValueError) as refused_natively:
        sender._engine.set_token(secret)
    sender.set_token(secret + b"!")
    texts = [
        repr(sender),
        repr(vars(sender)),
        repr(sender._engine),
        str(refused.value),
        str(refused_natively.value),
    ]
    for text in texts:
        assert "SeCrEt" not in text
        assert str(list(secret))[1:-1] not in text


@pytest.mark.parametrize(
    ("changes", "error"),
    [
        ({"version": 0}, ValueError),
        ({"version": 4}, ValueError),
        ({"version": True}, TypeError),
        ({"token": bytes(7)}, ValueError),
        ({"port": 0}, ValueError),
        ({"pixel_count": 0}, ValueError),
        ({"source_pixels": ()}, ValueError),
        ({"source_pixels": (0, 2)}, ValueError),
        ({"source_pixels": (-1,)}, ValueError),
        ({"source_pixels": [0, 1]}, TypeError),
        ({"source_pixels": (0.0,)}, TypeError),
        ({"channel_order": (0, 1)}, ValueError),
        ({"channel_order": (0, 1, 1)}, ValueError),
        ({"channel_order": (1, 2, 3)}, ValueError),
        ({"channel_order": (0, 1, 2, 3, 4)}, ValueError),
        ({"channel_order": ()}, ValueError),
        ({"channel_order": [0, 1, 2]}, TypeError),
        ({"version": 1, "source_pixels": (0,) * 256}, ValueError),
        ({"version": 2, "source_pixels": (0,) * 21833}, ValueError),
        ({"version": 3, "source_pixels": (0,) * 76801}, ValueError),
    ],
)
def test_a_layout_the_light_cannot_take_is_refused(
    changes: dict[str, object], error: type[Exception]
) -> None:
    settings: dict[str, object] = {
        "version": 3,
        "token": TOKEN,
        "pixel_count": 2,
        "source_pixels": (0, 1),
        "channel_order": RGB,
    }
    with pytest.raises(error):
        TwinklySender._test_sender(**(settings | changes))  # type: ignore[arg-type]


@pytest.mark.parametrize("destination", ["127.0.0.1", IPv4Address("127.0.0.1")])
def test_loopback_delivery_token_change_and_close(
    destination: str | IPv4Address,
) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as light:
        light.bind(("127.0.0.1", 0))
        light.settimeout(1)
        sender = TwinklySender(
            destination=destination,
            port=light.getsockname()[1],
            version=3,
            token=TOKEN,
            pixel_count=301,
            source_pixels=tuple(range(301)),
            channel_order=RGB,
        )
        frame = numbered(301, 3)
        senders = set()
        for token in (TOKEN, OTHER_TOKEN):
            sender.set_token(token)
            sender.send(frame)
            received = [light.recvfrom(2048) for _ in range(2)]
            assert b"".join(packet[12:] for packet, _ in received) == frame.tobytes()
            assert {packet[1:9] for packet, _ in received} == {token}
            senders |= {address for _, address in received}
        # The new token went out over the same socket.
        assert len(senders) == 1
        sender.close()
        sender.close()
        assert sender.closed
        with pytest.raises(RuntimeError):
            sender.send(frame)
        with pytest.raises(RuntimeError):
            sender.set_token(TOKEN)


@pytest.mark.parametrize("operation", ["send", "set_token", "close"])
def test_contended_calls_release_the_gil(operation: str) -> None:
    sender = strip(3, 1)
    gate = _native._TestLockGate()
    attempted, completed = threading.Event(), threading.Event()

    def contend() -> None:
        attempted.set()
        if operation == "send":
            sender.send(bytes(3))
        elif operation == "set_token":
            sender.set_token(OTHER_TOKEN)
        else:
            sender.close()
        completed.set()

    interval = sys.getswitchinterval()
    faulthandler.dump_traceback_later(15, exit=True)
    try:
        sys.setswitchinterval(30)
        with ThreadPoolExecutor(max_workers=2) as pool:
            holder = pool.submit(sender._engine._test_hold_lock, gate)
            gate.wait_entered()
            waiter = pool.submit(contend)
            try:
                assert attempted.wait(2)
                assert not gate.timed_out and not completed.is_set()
            finally:
                gate.release()
            holder.result(timeout=7)
            waiter.result(timeout=7)
        assert completed.is_set() and not gate.timed_out
    finally:
        sys.setswitchinterval(interval)
        gate.release()
        sender.close()
        faulthandler.cancel_dump_traceback_later()
