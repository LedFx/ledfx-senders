"""Public owned Hue sender; strict independent oracle uses dummy credentials."""

import errno
import os
import socket
import subprocess
import sys
import time
from collections.abc import Callable, Iterator
from concurrent.futures import Future, ThreadPoolExecutor
from ipaddress import IPv6Address
from pathlib import Path
from threading import Thread
from typing import TYPE_CHECKING

import numpy as np
import pytest
from colors import captured, frame_of, shown
from hue_support import (
    BridgeRelay,
    StrictOracle,
    lifecycle_watchdog,
    openssl_executable,
    oracle_executable,
    socket_handles,
)
from reference.hue.simulator import HueArea

from led_protocols import _native
from led_protocols._sender import Wire
from led_protocols.frames import Frame

UUID = "12345678-1234-1234-1234-123456789abc"
IDENTITY = b"hue-fixture"
KEY = bytes(range(16))


def make_sender(port: int = 2100, send_timeout: float = 0.2) -> "HueSender":
    from led_protocols.hue import HueSender

    return HueSender(
        "127.0.0.1",
        (7,),
        port=port,
        psk_identity=IDENTITY,
        client_key=KEY,
        entertainment_id=UUID,
        send_timeout=send_timeout,
    )


def messages(plaintext: bytes) -> list[bytes]:
    """Those of an area with one channel."""
    assert len(plaintext) % 59 == 0
    return [plaintext[i : i + 59] for i in range(0, len(plaintext), 59)]


# Missing root export or eager socket/session construction breaks this lifecycle.
def test_constructor_is_inert_and_root_export_is_canonical() -> None:
    from led_protocols import HueSender
    from led_protocols.hue import HueSender as Canonical

    assert HueSender is Canonical
    sender = make_sender()
    assert not sender.connected and not sender.closed
    assert repr(sender) == "HueSender('127.0.0.1', 1 LED)"
    sender.service()
    sender.close()
    sender.close(blackout=True)
    assert sender.closed and not sender.connected
    sender.service()
    for call in (sender.connect, lambda: sender.send(bytes(3))):
        with pytest.raises(RuntimeError, match="^sender closed$"):
            call()


@pytest.mark.parametrize("timeout", [0, -1, float("nan"), float("inf"), True, 1e308])
@pytest.mark.parametrize("field", ["send_timeout", "close_timeout"])
def test_invalid_timeout_is_rejected(timeout: float, field: str) -> None:
    from led_protocols.hue import HueSender

    arguments: dict[str, object] = {
        "host": "127.0.0.1",
        "psk_identity": IDENTITY,
        "client_key": KEY,
        "entertainment_id": UUID,
        "channel_ids": (7,),
    }
    arguments[field] = timeout
    with pytest.raises((TypeError, ValueError)):
        HueSender(**arguments)  # type: ignore[arg-type]


@pytest.mark.parametrize("timeout", [-1, float("nan"), float("inf"), True, 1e308, "1"])
def test_connect_refuses_a_time_that_cannot_be(timeout: float) -> None:
    sender = make_sender()
    with pytest.raises((TypeError, ValueError)):
        sender.connect(timeout)
    sender.close()


@pytest.mark.parametrize(
    "field,value",
    [
        ("host", "localhost"),
        ("host", "[::1]"),
        ("port", 0),
        ("port", 65536),
        ("port", True),
        ("psk_identity", b""),
        ("psk_identity", bytes(65536)),
        ("client_key", b""),
        ("client_key", bytes(65536)),
        ("psk_identity", bytearray(b"id")),
        ("client_key", "secret"),
        ("entertainment_id", "invalid"),
        ("entertainment_id", "é" * 36),
        ("channel_ids", ()),
        ("channel_ids", (7, 7)),
        ("channel_ids", [7]),
        ("channel_ids", (-1,)),
        ("channel_ids", (256,)),
        ("channel_ids", (True,)),
        ("sequence", -1),
        ("sequence", 256),
        ("sequence", True),
    ],
    ids=[f"invalid-{index}" for index in range(22)],
)
def test_constructor_rejects_invalid_metadata(field: str, value: object) -> None:
    from led_protocols.hue import HueSender

    arguments: dict[str, object] = {
        "host": "127.0.0.1",
        "psk_identity": IDENTITY,
        "client_key": KEY,
        "entertainment_id": UUID,
        "channel_ids": (7,),
    }
    arguments[field] = value
    with pytest.raises((TypeError, ValueError)):
        HueSender(**arguments)  # type: ignore[arg-type]


@pytest.mark.parametrize("destination", ["127.0.0.1", "::1"])
def test_numeric_addresses_do_not_connect_in_constructor(destination: str) -> None:
    from led_protocols.hue import HueSender

    sender = HueSender(
        destination,
        tuple(range(256)),
        psk_identity=b"id\0opaque",
        client_key=KEY,
        entertainment_id=UUID,
    )
    assert not sender.connected
    sender.close()


def test_send_requires_connection_and_matching_count() -> None:
    sender = make_sender()
    with pytest.raises(ValueError):
        sender.send(bytes(6))
    for frame in (bytes(3), np.zeros((1, 3), ">f4")):
        with pytest.raises(RuntimeError, match=r"^call connect\(\) first$"):
            sender.send(frame)
    sender.close()


def test_a_call_from_before_0_13_says_that_the_host_comes_first() -> None:
    from led_protocols.hue import HueSender

    make: Callable[..., HueSender] = HueSender
    with pytest.raises(TypeError, match="host"):
        make(
            destination="127.0.0.1",
            channel_ids=(7,),
            psk_identity=IDENTITY,
            client_key=KEY,
            entertainment_id=UUID,
        )


def test_connect_without_time_gives_up_at_once_and_may_be_tried_again() -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as silent:
        silent.bind(("127.0.0.1", 0))
        sender = make_sender(silent.getsockname()[1])
        for timeout in (0, 0.05, 0.05):
            with pytest.raises(TimeoutError):
                sender.connect(timeout)
            assert not sender.connected and not sender.closed
            assert sender._engine._test_holds() == (False, True)
        with pytest.raises(ConnectionError, match="call connect\\(\\) again"):
            sender.send(bytes(3))
        sender.close()
    assert sender._engine._test_holds() == (False, False)


def test_a_bridge_that_is_off_is_refused_with_the_number_of_the_error() -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as closed:
        closed.bind(("127.0.0.1", 0))
        port = closed.getsockname()[1]
    with pytest.raises(ConnectionRefusedError) as error, make_sender(port) as sender:
        raise AssertionError("the block ran")
    assert error.value.errno == errno.ECONNREFUSED
    sender = make_sender(port)
    with pytest.raises(ConnectionRefusedError):
        sender.connect()
    sender.close(blackout=True)


@pytest.fixture
def oracle() -> Iterator[StrictOracle]:
    with StrictOracle(oracle_executable(), IDENTITY, KEY) as peer:
        yield peer


@pytest.mark.hue_oracle
@pytest.mark.parametrize("cookie_exchange", [False, True], ids=["no-cookie", "cookie"])
def test_public_sender_answers_independent_cookie_challenge(
    cookie_exchange: bool,
) -> None:
    with StrictOracle(
        oracle_executable(), IDENTITY, KEY, cookie_exchange=cookie_exchange
    ) as peer:
        sender = make_sender(peer.port)
        expected = (
            b"HueStream\x02\0\0\0\0\0\0"
            + b"12345678-1234-1234-1234-123456789abc"
            + b"\7\1\1\2\2\xff\xff"
        )
        try:
            sender.connect()
            sender.send(b"\1\2\xff")
            assert peer.receive(len(expected), 2) == expected
            assert peer.authenticated
            assert peer.identity == IDENTITY
            assert peer.negotiated == ("DTLSv1.2", "PSK-AES128-GCM-SHA256")
            assert peer.cookie_challenged is cookie_exchange
            assert peer.cookie_verified is cookie_exchange
        finally:
            sender.close()


@pytest.mark.hue_oracle
@pytest.mark.parametrize(
    "rgb,ids,suffix",
    [
        (b"\xff\x80\0", (0,), "00ffff80800000"),
        (b"\0\x22\xff", (7,), "0700002222ffff"),
        (b"\1\2\3\0\x22\xff", (12, 7), "0c0101020203030700002222ffff"),
    ],
)
@pytest.mark.parametrize(
    "sequence,prefix",
    [
        (0, b"HueStream\x02\0\0\0\0\0\0"),
        (254, b"HueStream\x02\0\xfe\0\0\0\0"),
        (255, b"HueStream\x02\0\xff\0\0\0\0"),
    ],
)
def test_literal_vectors_and_sequence_is_constant(
    oracle: StrictOracle,
    rgb: bytes,
    ids: tuple[int, ...],
    suffix: str,
    sequence: int,
    prefix: bytes,
) -> None:
    from led_protocols.encoders import encode_hue
    from led_protocols.hue import HueSender

    identifier = "12345678-1234-5678-1234-567812345678"
    sender = HueSender(
        "127.0.0.1",
        ids,
        port=oracle.port,
        psk_identity=IDENTITY,
        client_key=KEY,
        entertainment_id=identifier,
        sequence=sequence,
    )
    expected = prefix + identifier.encode() + bytes.fromhex(suffix)
    try:
        sender.connect()
        assert sender.connected and not sender.closed
        sender.connect()
        sender.send(rgb)
        sender.send(rgb)
        assert oracle.receive(len(expected) * 2, 2) == expected * 2
        assert (
            encode_hue(rgb, ids, entertainment_id=identifier, sequence=sequence)
            == expected
        )
    finally:
        sender.close()
    assert sender.closed and not sender.connected


@pytest.mark.hue_oracle
@pytest.mark.parametrize(
    "frame,want",
    [
        (b"\1\2\xff", b"\1\2\xff"),
        (bytearray(b"\1\2\xff"), b"\1\2\xff"),
        (memoryview(b"\1\2\xff"), b"\1\2\xff"),
        (np.array([[True, False, True]]), b"\1\0\1"),
        *[
            (np.array([[1, 2, 255]], dtype=dtype), b"\1\2\xff")
            for dtype in ["u1", "i2", "u8", "f4", "f8", ">f8", np.longdouble]
        ],
        (np.array([[-0.9, 255.9, 2.9]]), b"\0\xff\2"),
        (np.array([[-300, 256, 1e300]]), b"\0\xff\xff"),
        (np.array([[1, 99, 2, 99, 255, 99]])[:, ::2], b"\1\2\xff"),
    ],
)
def test_numeric_frames_match_wire(
    oracle: StrictOracle,
    frame: Frame,
    want: bytes,
) -> None:
    sender = make_sender(oracle.port)
    expected = (
        b"HueStream\x02\0\0\0\0\0\0"
        + UUID.encode()
        + bytes([7, want[0], want[0], want[1], want[1], want[2], want[2]])
    )
    try:
        sender.connect()
        sender.send(frame)
        assert oracle.receive(len(expected), 2) == expected
    finally:
        sender.close()


@pytest.mark.hue_oracle
@pytest.mark.parametrize("dtype", ["f4", "f8", ">f8", np.longdouble])
def test_invalid_numeric_input_leaves_session_usable(
    oracle: StrictOracle,
    dtype: object,
) -> None:
    sender = make_sender(oracle.port)
    try:
        sender.connect()
        with pytest.raises(ValueError):
            sender.send(np.array([[256, 0, float("nan")]], dtype=dtype))  # type: ignore[arg-type]
        oracle.expect_no_plaintext(0.03)
        assert sender.connected
        sender.send(bytes(3))
        assert len(oracle.receive(59, 2)) == 59
    finally:
        sender.close()


@pytest.mark.hue_oracle
def test_uppercase_uuid_is_preserved(oracle: StrictOracle) -> None:
    from led_protocols.hue import HueSender

    sender = HueSender(
        "127.0.0.1",
        (7,),
        port=oracle.port,
        psk_identity=IDENTITY,
        client_key=KEY,
        entertainment_id=UUID.upper(),
    )
    try:
        sender.connect()
        sender.send(bytes(3))
        assert oracle.receive(59, 2)[16:52] == UUID.upper().encode()
    finally:
        sender.close()


@pytest.mark.hue_oracle
def test_snapshot_owns_mutable_frame_before_session_lock(oracle: StrictOracle) -> None:
    sender = make_sender(oracle.port)
    sender.connect()
    frame = bytearray(b"\1\2\3")
    gate = _native._TestLockGate()
    failures: list[BaseException] = []

    def send() -> None:
        try:
            sender._engine._test_send_after_snapshot(frame, gate)
        except BaseException as exc:  # noqa: BLE001 - propagate worker failures
            failures.append(exc)

    thread = Thread(target=send)
    thread.start()
    try:
        gate.wait_entered()
        frame[:] = b"\xff\xff\xff"
        sender.service()
    finally:
        gate.release()
        thread.join(3)
        sender.close()
    assert not thread.is_alive() and not gate.timed_out
    assert not failures, failures
    assert oracle.receive(59, 2)[52:] == b"\7\1\1\2\2\3\3"


@pytest.mark.hue_oracle
def test_buffer_callbacks_can_reenter_service(oracle: StrictOracle) -> None:
    if __import__("sys").version_info < (3, 12):
        pytest.skip("Python buffer protocol hook requires 3.12+")
    sender = make_sender(oracle.port)
    sender.connect()
    calls: list[str] = []

    class Exporter:
        def __buffer__(self, flags: int) -> memoryview:
            sender.service()
            calls.append("acquire")
            return memoryview(b"\1\2\3")

        def __release_buffer__(self, view: memoryview) -> None:
            sender.service()
            calls.append("release")

    try:
        sender._engine.send(Exporter())
        assert oracle.receive(59, 2)[52:] == b"\7\1\1\2\2\3\3"
        assert calls == ["acquire", "release"]
    finally:
        sender.close()


if TYPE_CHECKING:
    from led_protocols.hue import HueSender


def test_service_skips_busy_engine_and_close_cancels_waiting_send() -> None:
    lifecycle_watchdog("busy")


def test_busy_send_lock_wait_keeps_absolute_deadline() -> None:
    lifecycle_watchdog("deadline")


def test_close_interrupts_silent_connect_and_prevents_reconnect() -> None:
    lifecycle_watchdog("cancel")


def test_silent_connect_has_bounded_timeout_and_releases_resources() -> None:
    lifecycle_watchdog("silent")


@pytest.mark.hue_oracle
def test_a_failed_connect_may_be_tried_again(oracle: StrictOracle) -> None:
    lifecycle_watchdog("failed", oracle.port)
    oracle.expect_no_plaintext(0.03)


@pytest.mark.hue_oracle
def test_simultaneous_send_service_close_releases_connected_owner(
    oracle: StrictOracle,
) -> None:
    lifecycle_watchdog("simultaneous", oracle.port)
    oracle.expect_no_plaintext(0.03)


@pytest.mark.hue_oracle
@pytest.mark.parametrize("channels", [20, 21, 40, 256])
def test_an_area_goes_out_in_messages_of_twenty_channels(
    oracle: StrictOracle, channels: int
) -> None:
    from led_protocols.encoders import encode_hue
    from led_protocols.hue import HueSender

    ids = tuple(range(channels))[::-1]
    now = 0.0
    sender = captured(
        lambda: HueSender(
            "127.0.0.1",
            ids,
            port=oracle.port,
            psk_identity=IDENTITY,
            client_key=KEY,
            entertainment_id=UUID,
        ),
        Wire(clock=lambda: now),
    )
    frame = frame_of(channels, "float32")
    sender.connect()
    sender.send(frame)
    now = 0.04
    sender.service()
    sender.close(blackout=True)
    picture, dark = (
        b"".join(
            encode_hue(part[at : at + 20], ids[at : at + 20], entertainment_id=UUID)
            for at in range(0, channels, 20)
        )
        for part in (frame, np.zeros_like(frame))
    )
    received = oracle.receive(len(picture) * 3, 5)
    assert received == picture * 2 + dark
    area = HueArea(ids)
    area.receive(received[: len(picture)])
    assert area.leds == [led[:3] for led in shown(frame)]
    assert not area.refused


@pytest.mark.hue_oracle
def test_connected_connect_is_a_noop_even_when_engine_is_busy(
    oracle: StrictOracle,
) -> None:
    from led_protocols.hue import HueSender

    sender = HueSender(
        "127.0.0.1",
        (7,),
        port=oracle.port,
        psk_identity=IDENTITY,
        client_key=KEY,
        entertainment_id=UUID,
    )
    sender.connect()
    gate = _native._TestLockGate()
    failures: list[BaseException] = []

    def hold() -> None:
        try:
            sender._engine._test_hold_lock(gate)
        except BaseException as exc:  # noqa: BLE001 - propagate worker failures
            failures.append(exc)

    thread = Thread(target=hold)
    thread.start()
    try:
        gate.wait_entered()
        sender.connect()
        assert sender.connected
    finally:
        gate.release()
        thread.join(3)
        sender.close()
    assert not thread.is_alive() and not gate.timed_out
    assert not failures, failures


@pytest.mark.hue_oracle
def test_a_frame_is_sent_also_by_a_computer_that_stood_still(
    oracle: StrictOracle,
) -> None:
    # The time is over as soon as anybody looks at it. But nothing had to wait.
    sender = make_sender(oracle.port, send_timeout=1e-9)
    sender.connect()
    colors = [bytes([number] * 6) for number in range(20)]
    for color in colors:
        sender.send(color[:3])
    sender.close()
    received = messages(oracle.receive(59 * len(colors), 5))
    assert [message[53:] for message in received] == colors


@pytest.mark.hue_oracle
def test_a_send_that_waited_too_long_leaves_the_session(oracle: StrictOracle) -> None:
    sender = make_sender(oracle.port, send_timeout=0.01)
    sender.connect()
    gate = _native._TestLockGate()
    with ThreadPoolExecutor(max_workers=1) as pool:
        holder = pool.submit(sender._engine._test_hold_lock, gate)
        try:
            gate.wait_entered()
            with pytest.raises(TimeoutError):
                sender.send(bytes([1, 2, 3]))
        finally:
            gate.release()
        holder.result(timeout=30)
    oracle.expect_no_plaintext(0.03)
    assert sender.connected
    sender.close(blackout=True)
    assert oracle.receive(59, 2)[52:] == bytes([7, 0, 0, 0, 0, 0, 0])


@pytest.mark.hue_oracle
@pytest.mark.parametrize("is_busy", [False, True])
def test_a_close_without_time_ends_the_session_and_drops_the_key(
    oracle: StrictOracle, is_busy: bool
) -> None:
    from led_protocols.hue import HueSender

    before = socket_handles()
    sender = HueSender(
        "127.0.0.1",
        (7,),
        port=oracle.port,
        psk_identity=IDENTITY,
        client_key=KEY,
        entertainment_id=UUID,
        close_timeout=1e-9,
    )
    sender.connect()
    connected = socket_handles()
    assert sender._engine._test_holds() == (True, True)
    gate = _native._TestLockGate()
    with ThreadPoolExecutor(max_workers=1) as pool:
        holders: list[Future[None]] = []
        if is_busy:
            holders.append(pool.submit(sender._engine._test_hold_lock, gate))
            gate.wait_entered()
        sender.close(blackout=True)
        assert sender.closed and not sender.connected
        gate.release()
        for holder in holders:
            # The call that outlasted close cleans up.
            holder.result(timeout=30)
    assert sender._engine._test_holds() == (False, False)
    if before is not None and connected is not None:
        assert len(connected - before) == 1
        assert socket_handles() == before
    if is_busy:
        oracle.expect_no_plaintext(0.03)
    else:
        # The dark picture is tried once, whatever the time.
        assert oracle.receive(59, 10)[52:] == bytes([7, 0, 0, 0, 0, 0, 0])


@pytest.mark.hue_oracle
def test_service_sends_the_newest_frame_again_as_fast_as_the_bridge_passes_it_on(
    oracle: StrictOracle,
) -> None:
    now = 0.0
    wire = Wire(clock=lambda: now)
    sender = captured(lambda: make_sender(oracle.port), wire)
    sender.connect()
    sender.service()
    sender.service(now=True)
    oracle.expect_no_plaintext(0.03)
    sender.send(bytes([1, 2, 3]))
    sender.send(bytes([4, 5, 6]))
    now = 0.031
    sender.service()
    assert sender.service_interval == 0.04
    now = 0.04
    sender.service()
    sender.service()
    now = 0.08
    sender.service()
    sender.service(now=True)
    sender.close()
    sender.service(now=True)
    colors = [message[53::2] for message in messages(oracle.receive(59 * 5, 2))]
    assert colors == [bytes([1, 2, 3]), *[bytes([4, 5, 6])] * 4]


@pytest.mark.hue_oracle
def test_after_a_lost_session_the_same_sender_connects_again() -> None:
    with BridgeRelay() as relay:
        sender = make_sender(relay.port)
        for number in range(1, 4):
            with StrictOracle(oracle_executable(), IDENTITY, KEY) as bridge:
                relay.lead_to(bridge.port)
                sender.connect()
                assert sender.connected
                if number > 1:
                    # The picture from before, which the new session has not shown.
                    sender.service()
                    assert bridge.receive(59, 2)[53::2] == bytes([number - 1] * 3)
                sender.send(bytes([number] * 3))
                size = 59 if number == 1 else 118
                assert bridge.receive(size, 2)[-6::2] == bytes([number] * 3)
                bridge.command("close")
                give_up_at = time.monotonic() + 30
                with pytest.raises(ConnectionError):
                    while time.monotonic() < give_up_at:
                        sender.service()
                        time.sleep(0.005)
                assert not sender.connected and not sender.closed
                with pytest.raises(ConnectionError, match="call connect\\(\\) again"):
                    sender.send(bytes([number] * 3))
        sender.close()


@pytest.mark.hue_oracle
def test_nothing_follows_the_dark_picture_of_another_thread(
    oracle: StrictOracle,
) -> None:
    sender = make_sender(oracle.port, send_timeout=30.0)
    sender.connect()

    def program() -> int:
        sent = 0
        while True:
            try:
                sender.send(bytes([1, 2, 3]))
            except RuntimeError as error:
                assert str(error) == "sender closed"
                return sent
            sent += 1
            sender.service()
            # The server can't read as fast as this can send, and its buffer isn't large.
            time.sleep(0.005)

    with ThreadPoolExecutor(max_workers=1) as pool:
        running = pool.submit(program)
        oracle.receive(59 * 10, 30)
        sender.close(blackout=True)
        frames = running.result(timeout=30)
    # UDP may lose some, and the one that close interrupted may have gone out.
    give_up_at = time.monotonic() + 10
    while (received := messages(oracle.receive(59, 2)))[-1][53:] != bytes(6):
        assert time.monotonic() < give_up_at, "no dark picture at the end"
        time.sleep(0.01)
    time.sleep(0.05)
    *others, last = messages(oracle.receive(59, 2))
    assert len(others) == len(received) - 1
    assert 10 <= len(others) <= frames + 1
    assert {message[53::2] for message in others} == {bytes([1, 2, 3])}
    assert last[53:] == bytes(6)


@pytest.mark.hue_oracle
def test_the_key_is_in_no_repr_and_no_error(
    oracle: StrictOracle, capfd: pytest.CaptureFixture[str]
) -> None:
    sender = make_sender(oracle.port)
    sender.connect()
    texts = [repr(sender), repr(vars(sender)), repr(sender._engine)]
    oracle.command("close")
    calls: tuple[Callable[[], object], ...] = (
        lambda: sender.send(bytes(4)),
        lambda: [(sender.service(), time.sleep(0.005)) for _ in range(2000)],
        lambda: sender.send(bytes(3)),
        lambda: sender.connect(0),
        lambda: (sender.close(), sender.connect()),
        lambda: make_sender(0),
    )
    for call in calls:
        with pytest.raises((ValueError, OSError, RuntimeError)) as error:
            call()
        texts += [repr(error.value), str(error.value), repr(error.value.__context__)]
    texts += capfd.readouterr()
    for text in texts:
        for secret in (KEY.hex(), repr(KEY)[2:-1], str(list(KEY))[1:-1]):
            assert secret not in text


@pytest.mark.skipif(sys.platform != "linux", reason="reads its memory from /proc")
def test_without_a_session_close_leaves_no_key_in_memory() -> None:
    """With one, the Rust tests look at the sender's own copies: the encryption library
    may leave another."""
    script = Path(__file__).with_name("hue_key_in_memory.py")
    result = subprocess.run(
        [sys.executable, str(script), os.urandom(16).hex()],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    assert result.returncode == 0, result.stderr
    open_, closed = map(int, result.stdout.split())
    assert open_ > 0
    assert closed == 0


@pytest.mark.hue_oracle
@pytest.mark.parametrize("sequence", [0, 255])
@pytest.mark.parametrize("destination", ["::1", IPv6Address("::1")])
def test_ipv6_authenticated_literal_frames(
    sequence: int, destination: str | IPv6Address
) -> None:
    from led_protocols.hue import HueSender

    try:
        with socket.socket(socket.AF_INET6, socket.SOCK_DGRAM) as capability:
            capability.bind(("::1", 0))
    except OSError as exc:
        pytest.skip(f"IPv6 loopback unavailable: {exc}")
    with StrictOracle(oracle_executable(), IDENTITY, KEY, ipv6=True) as peer:
        sender = HueSender(
            destination,
            (7,),
            port=peer.port,
            psk_identity=IDENTITY,
            client_key=KEY,
            entertainment_id=UUID,
            sequence=sequence,
        )
        expected = (
            b"HueStream\2\0"
            + bytes([sequence])
            + bytes(4)
            + UUID.encode()
            + b"\7\1\1\2\2\3\3"
        )
        try:
            sender.connect()
            sender.send(b"\1\2\3")
            sender.send(b"\1\2\3")
            assert peer.receive(len(expected) * 2, 2) == expected * 2
            assert peer.negotiated == ("DTLSv1.2", "PSK-AES128-GCM-SHA256")
        finally:
            sender.close()


@pytest.mark.hue_oracle
def test_idle_peer_close_notify_service_disposes_and_send_fails() -> None:
    with StrictOracle(oracle_executable(), IDENTITY, KEY) as peer:
        sender = make_sender(peer.port)
        sender.connect()
        peer.command("close")
        deadline = time.monotonic() + 1
        try:
            while sender.connected:
                try:
                    sender.service()
                except ConnectionError as error:
                    assert "the bridge has ended the session" in str(error)
                    break
                assert time.monotonic() < deadline, "idle peer alert was not detected"
                time.sleep(0.005)
            assert not sender.connected
            assert not sender._engine._test_holds()[0]
            with pytest.raises(ConnectionError):
                sender.send(bytes(3))
            with pytest.raises((ConnectionError, TimeoutError)):
                sender.connect(0.1)  # this peer takes one session only
            peer.expect_no_plaintext(0.03)
        finally:
            sender.close()


@pytest.mark.hue_oracle
def test_authenticated_silence_does_not_imply_udp_peer_death(
    oracle: StrictOracle,
) -> None:
    oracle_sender = make_sender(oracle.port)
    oracle_sender.connect()
    try:
        oracle.command("silence")
        assert oracle.authenticated
        for _ in range(3):
            oracle_sender.service()
            assert oracle_sender.connected
        oracle_sender.send(bytes(3))
        assert oracle_sender.connected
        oracle.expect_no_plaintext(0.03)
    finally:
        oracle_sender.close()


@pytest.mark.hue_oracle
@pytest.mark.parametrize("identity, accepted", [(IDENTITY, True), (b"wrong", False)])
def test_oracle_enforces_identity(
    oracle: StrictOracle,
    identity: bytes,
    accepted: bool,
) -> None:
    command = [
        openssl_executable(),
        "s_client",
        "-dtls1_2",
        "-connect",
        f"127.0.0.1:{oracle.port}",
        "-cipher",
        "PSK-AES128-GCM-SHA256",
        "-psk_identity",
        identity.decode(),
        "-psk",
        KEY.hex(),
        "-quiet",
        "-ign_eof",
    ]
    client = subprocess.Popen(
        command,
        stdin=subprocess.PIPE,
        stdout=subprocess.DEVNULL,
        stderr=subprocess.DEVNULL,
    )
    try:
        assert client.stdin is not None
        client.stdin.write(b"strict-oracle-identity-check")
        client.stdin.flush()
        if accepted:
            # Starting openssl and its DTLS handshake can take seconds on a
            # Windows runner; receive returns as soon as the bytes arrive.
            assert oracle.receive(28, 10) == b"strict-oracle-identity-check"
            assert oracle.identity == IDENTITY
            assert oracle.negotiated == ("DTLSv1.2", "PSK-AES128-GCM-SHA256")
        else:
            oracle.expect_no_plaintext(timeout=0.3)
    finally:
        client.terminate()
        client.wait(timeout=2)
        if client.stdin is not None:
            client.stdin.close()


@pytest.mark.hue_oracle
@pytest.mark.parametrize(
    ("rejection", "reason"),
    [
        ("identity", "doesn't know this psk_identity"),
        # OpenSSL drops what it can't decrypt, without a word.
        ("key", "the client_key right"),
        ("suite", r"refused the session \(TLS alert 40\)"),
    ],
)
def test_a_refusal_says_why(rejection: str, reason: str) -> None:
    from led_protocols import HueSender

    with StrictOracle(
        oracle_executable(),
        IDENTITY,
        KEY,
        "PSK-AES128-CCM" if rejection == "suite" else "PSK-AES128-GCM-SHA256",
    ) as peer:
        sender = HueSender(
            "127.0.0.1",
            (7,),
            port=peer.port,
            psk_identity=b"wrong" if rejection == "identity" else IDENTITY,
            client_key=b"\xff" * 16 if rejection == "key" else KEY,
            entertainment_id=UUID,
        )
        try:
            error = TimeoutError if rejection == "key" else ConnectionError
            with pytest.raises(error, match=reason):
                sender.connect(0.5 if rejection == "key" else 5)
            assert not sender.connected
            peer.expect_no_plaintext(0.03)
            assert not peer.authenticated
        finally:
            sender.close()
