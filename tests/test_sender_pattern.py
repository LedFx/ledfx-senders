"""What every sender has in common: how it is made, used, kept awake and closed."""

import contextlib
import functools
import inspect
import itertools
import socket
import struct
import threading
import time
from collections.abc import Callable, Iterator

import numpy as np
import pytest
from busy_engine import SECONDS, assert_waits_without_the_gil
from colors import Clock, sent
from reference.lifx.simulator import LifxLight
from reference.light import Light
from reference.nanoleaf.simulator import NanoleafPanels
from reference.wiz.simulator import WizLamp

import led_protocols
from led_protocols import (
    ArtNetSender,
    DDPSender,
    E131Sender,
    LifxSender,
    NanoleafSender,
    OPCSender,
    OSCSender,
    Sender,
    TwinklySender,
    UDPRealtimeSender,
    WizSender,
)
from led_protocols._sender import Host, Wire, _on_wire

# As many as the smallest light can have: the runs of a WiZ strip.
LEDS = 12
HOST = "192.0.2.10"
SERIAL = bytes.fromhex("d073d5010203")
SENDERS: dict[str, Callable[[Host], Sender]] = {
    "ArtNetSender": lambda host: ArtNetSender(host, LEDS),
    "E131Sender": lambda host: E131Sender(host, LEDS),
    "DDPSender": lambda host: DDPSender(host, LEDS),
    "LifxSender": lambda host: LifxSender(host, LEDS, serial=SERIAL),
    "NanoleafSender": lambda host: NanoleafSender(host, tuple(range(LEDS))),
    "OPCSender": lambda host: OPCSender(host, LEDS),
    "OSCSender": lambda host: OSCSender(host, LEDS, arguments="all"),
    "TwinklySender": lambda host: TwinklySender(host, LEDS, token=bytes(8)),
    "UDPRealtimeSender": lambda host: UDPRealtimeSender(host, LEDS),
    "WizSender": lambda host: WizSender(host, run_widths=(1,) * LEDS),
}
# What may be given by position, where that isn't the host and the number of LEDs.
POSITIONAL = {
    "NanoleafSender": ["host", "panel_ids"],
    "OSCSender": ["host", "pixel_count", "path"],
    "WizSender": ["host"],
}
# The settings for which no value is right for everybody.
NEEDED: dict[str, dict[str, object]] = {
    "LifxSender": {"serial": SERIAL},
    "TwinklySender": {"token": bytes(8)},
}
# Where a datagram has its number, for those that count.
SEQUENCE = {"ArtNetSender": 12, "DDPSender": 1, "E131Sender": 111}
# After how many seconds sACN repeats a picture.
SACN_DUE = 0.8
# The lights that keep a picture without being told again.
KEEPERS = {"LifxSender", "NanoleafSender", "OPCSender"}
# The lights whose datagrams don't end with the levels as they are.
LIGHTS: dict[str, Callable[[], Light | LifxLight]] = {
    "LifxSender": lambda: LifxLight(LEDS, SERIAL),
    "NanoleafSender": lambda: NanoleafPanels(2, range(LEDS)),
    "WizSender": lambda: WizLamp(segments=LEDS),
}
FRAME = bytes(range(1, LEDS * 3 + 1))
DARK = bytes(LEDS * 3)


@pytest.fixture(params=SENDERS)
def name(request: pytest.FixtureRequest) -> str:
    return str(request.param)


@pytest.fixture
def clock() -> Clock:
    return Clock()


@pytest.fixture
def light(name: str, clock: Clock) -> Iterator[Sender]:
    """A sender whose datagrams stay here."""
    with _on_wire(Wire(mode="capture", clock=clock)):
        sender = SENDERS[name](HOST)
    yield sender
    sender.close()


@pytest.fixture
def gone(name: str, clock: Clock) -> Iterator[Sender]:
    """A sender to a port that nobody listens on."""
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as closed:
        closed.bind(("127.0.0.1", 0))
        receiver = f"127.0.0.1:{closed.getsockname()[1]}"
    with _on_wire(Wire(receiver=receiver, clock=clock)):
        sender = SENDERS[name](HOST)
    yield sender
    sender.close()


def is_picture(sender: Sender, packet: bytes) -> bool:
    """Not so for what E1.31 sends besides: who it is, and the end of a stream."""
    if isinstance(sender, E131Sender):
        return len(packet) == 638 and not packet[112] & 0x40
    return True


def levels(sender: Sender, packet: bytes) -> bytes:
    """The levels in a datagram. They fit in one."""
    if isinstance(sender, (ArtNetSender, E131Sender)):
        first = 18 if isinstance(sender, ArtNetSender) else 126
        assert not any(packet[first + len(DARK) :])
        return packet[first : first + len(DARK)]
    if isinstance(sender, OSCSender):
        floats = struct.Struct(f">{len(DARK)}f")
        return bytes(
            round(level * 255) for level in floats.unpack(packet[-floats.size :])
        )
    make = LIGHTS.get(type(sender).__name__)
    if make is None:
        return packet[-len(DARK) :]
    light = make()
    light.receive(packet)
    assert not light.refused
    return bytes(itertools.chain(*light.leds))


def picture_packets(sender: Sender) -> list[bytes]:
    return [packet for packet in sent(sender) if is_picture(sender, packet)]


def pictures(sender: Sender) -> list[bytes]:
    return [levels(sender, packet) for packet in picture_packets(sender)]


def test_a_block_connects_and_closes(light: Sender) -> None:
    assert not light.closed
    with light as same:
        assert same is light
        assert light.connected and not light.closed
        assert light.send(FRAME) is True
    assert light.closed and not light.connected
    assert pictures(light) == [FRAME]


def test_close_works_twice_and_ends_the_sender(light: Sender) -> None:
    light.close()
    light.close(blackout=True)
    assert light.closed
    with pytest.raises(RuntimeError, match="sender closed"):
        light.send(FRAME)
    with pytest.raises(RuntimeError, match="sender closed"):
        light.connect()
    light.service()
    light.service(now=True)
    assert sent(light) == []


def test_connect_opens_the_way_and_so_does_send(name: str) -> None:
    calls: tuple[Callable[[Sender], object], ...] = (
        Sender.connect,
        lambda sender: sender.send(FRAME),
    )
    for connect in calls:
        with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
            receiver.bind(("127.0.0.1", 0))
            with _on_wire(Wire(receiver=f"127.0.0.1:{receiver.getsockname()[1]}")):
                sender = SENDERS[name](HOST)
            assert not sender.connected
            connect(sender)
            assert sender.connected
            sender.close()
            assert not sender.connected


@pytest.mark.parametrize("now", [False, True])
def test_service_before_the_first_frame_sends_nothing(
    light: Sender, clock: Clock, now: bool
) -> None:
    light.service(now=now)
    clock.now += 1000
    light.service(now=now)
    assert sent(light) == []


def test_service_repeats_the_newest_picture_when_it_is_due(
    name: str, light: Sender, clock: Clock
) -> None:
    light.send(FRAME[::-1])
    clock.now += 0.1
    light.send(FRAME)
    interval = light.service_interval
    if name in KEEPERS:
        clock.now += 1000
        light.service()
        assert len(pictures(light)) == 2
        return
    assert interval is not None
    due = SACN_DUE if name == "E131Sender" else interval * 0.8
    clock.now += due - 0.01
    light.service()
    assert len(pictures(light)) == 2
    clock.now += interval * 0.2 + 0.02
    for _ in range(3):
        light.service()
    assert pictures(light) == [FRAME[::-1], FRAME, FRAME]
    clock.now += max(due, interval) + 0.01
    light.service()
    assert pictures(light)[3:] == [FRAME]
    if name in SEQUENCE:
        first, *others = [packet[SEQUENCE[name]] for packet in picture_packets(light)]
        assert others == [first + 1, first + 2, first + 3]


def test_service_now_sends_the_newest_picture_again_although_it_is_not_due(
    name: str, light: Sender, clock: Clock
) -> None:
    light.send(FRAME[::-1])
    clock.now += 1.01
    # Art-Net and DDP send each of them, sACN three.
    for _ in range(5):
        light.send(FRAME)
    # LIFX takes two frames a second from a light that doesn't answer, and WiZ 20.
    clock.now += 1.01 if name == "LifxSender" else 0.06
    light.service()  # LIFX has dropped some, so there it sends the newest.
    before = pictures(light)
    assert before[-1] == FRAME
    light.service()
    assert pictures(light) == before
    light.service(now=True)
    assert pictures(light) == [*before, FRAME]
    light.service()
    assert pictures(light) == [*before, FRAME]
    if name in SEQUENCE:
        *_, last, again = [packet[SEQUENCE[name]] for packet in picture_packets(light)]
        assert again == last + 1


def test_service_now_puts_the_next_repeat_off(
    name: str, light: Sender, clock: Clock
) -> None:
    light.send(FRAME)
    clock.now += 0.3
    light.service(now=True)
    assert pictures(light) == [FRAME] * 2
    interval = light.service_interval
    if name in KEEPERS or interval is None:
        return
    due = SACN_DUE if name == "E131Sender" else interval * 0.8
    clock.now += due - 0.01
    light.service()
    assert pictures(light) == [FRAME] * 2
    clock.now += 0.02
    light.service()
    assert pictures(light) == [FRAME] * 3


@pytest.mark.parametrize("name", ["LifxSender", "WizSender"])
@pytest.mark.parametrize("by_service", [True, False], ids=["service", "send"])
def test_service_now_waits_for_the_pace_of_the_light(
    light: Sender, clock: Clock, by_service: bool
) -> None:
    while light.send(FRAME):  # A LIFX light is behind after two frames.
        pass
    shown = pictures(light)
    for _ in range(3):
        light.service(now=True)
    assert pictures(light) == shown
    clock.now += 1.01 if isinstance(light, LifxSender) else 0.06
    for _ in range(2 if by_service else 1):
        if by_service:
            light.service()
        else:
            assert light.send(FRAME)
    assert pictures(light) == [*shown, FRAME]


def test_service_takes_no_time_as_in_0_12(light: Sender) -> None:
    light.send(FRAME)
    service: Callable[..., None] = light.service
    for call in (
        lambda: service(1.5),
        lambda: service(now=1.5),
        lambda: service(now=None),
    ):
        with pytest.raises(TypeError):
            call()
    assert pictures(light) == [FRAME]


@pytest.mark.parametrize("name", ["LifxSender", "WizSender"])
def test_service_sends_the_newest_frame_that_was_dropped(
    light: Sender, clock: Clock
) -> None:
    frames = [bytes([level] * len(FRAME)) for level in range(50, 250, 50)]
    *went_out, dropped = [light.send(frame) for frame in frames]
    assert went_out[0] and not dropped
    shown = pictures(light)
    light.service()
    assert pictures(light) == shown
    clock.now += 1.01
    light.service()
    assert pictures(light) == [*shown, frames[-1]]
    light.service()
    assert pictures(light) == [*shown, frames[-1]]


def test_a_call_once_in_an_interval_never_comes_too_early(
    name: str, light: Sender, clock: Clock
) -> None:
    light.send(FRAME)
    for calls in range(1, 6):
        # A timer is never exact.
        clock.now += (light.service_interval or 1) * (0.97 if calls % 2 else 1.03)
        light.service()
        # In sACN every second call, as its standard has a shortest time.
        repeats = 0 if name in KEEPERS else calls
        if name == "E131Sender":
            repeats = calls // 2
        assert len(pictures(light)) == 1 + repeats


def test_a_frame_puts_the_service_off(light: Sender, clock: Clock) -> None:
    for frame in (FRAME, FRAME[::-1]) * 3:
        clock.now += 0.7
        assert light.send(frame)
        light.service()
    assert len(pictures(light)) == 6


def test_a_refused_frame_is_not_what_service_repeats(
    light: Sender, clock: Clock
) -> None:
    light.send(FRAME)
    frame = np.zeros((LEDS, 3))
    frame[-1, -1] = float("nan")
    with pytest.raises(ValueError):
        light.send(frame)
    clock.now += 1000
    light.service()
    assert set(pictures(light)) == {FRAME}


@pytest.mark.parametrize("now", [False, True])
def test_service_sends_the_newest_frame_also_if_it_failed(
    name: str, clock: Clock, now: bool
) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        address = receiver.getsockname()
        with _on_wire(Wire(receiver=f"127.0.0.1:{address[1]}", clock=clock)):
            sender = SENDERS[name](HOST)
        sender.send(FRAME)
    newest = FRAME
    with pytest.raises(ConnectionRefusedError):
        for level in range(100):
            time.sleep(0.01)
            clock.now += 1.01  # Some lights don't take the next one sooner.
            newest = bytes([level]) + FRAME[1:]
            sender.send(newest)
    with pytest.raises(ValueError, match="NaN"):
        sender.send(np.full((LEDS, 3), np.nan))
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(address)
        receiver.settimeout(0.3)
        sender.service(now=now)
        for _ in range(2):
            sender.service()  # It is due at once, and then no more.
        arrived: list[bytes] = []
        with contextlib.suppress(TimeoutError):
            while True:
                arrived.append(receiver.recv(65535))
        shown = [levels(sender, p) for p in arrived if is_picture(sender, p)]
        assert shown == [newest]
    sender.close()


def test_only_a_blackout_sends_a_dark_picture(name: str) -> None:
    # DMX nodes keep the last levels for good, so there it goes out three times.
    times = 3 if name in ("ArtNetSender", "E131Sender") else 1
    nothing: list[bytes] = []
    for frames in (nothing, [FRAME]):
        for blackout, dark in ((False, nothing), (True, [DARK] * times)):
            with _on_wire(Wire(mode="capture")):
                sender = SENDERS[name](HOST)
            for frame in frames:
                sender.send(frame)
            sender.close(blackout=blackout)
            assert pictures(sender) == frames + dark


def test_a_blackout_gives_up_quietly_if_the_light_is_gone(gone: Sender) -> None:
    for _ in range(3):
        with contextlib.suppress(ConnectionRefusedError):
            gone.send(FRAME)
    gone.close(blackout=True)
    assert gone.closed


@pytest.mark.parametrize("now", [False, True])
def test_service_raises_what_send_raises(
    name: str, gone: Sender, clock: Clock, now: bool
) -> None:
    if name in KEEPERS and not now:
        pytest.skip("nothing to send")
    gone.send(FRAME)
    with pytest.raises(ConnectionRefusedError):
        for _ in range(SECONDS * 100):
            clock.now += gone.service_interval or 1
            gone.service(now=now)
            time.sleep(0.01)


def test_a_block_whose_light_is_off_raises_its_own_error(gone: Sender) -> None:
    with pytest.raises(ZeroDivisionError), gone as light:
        with contextlib.suppress(ConnectionRefusedError):
            light.send(FRAME)
        raise ZeroDivisionError
    assert gone.closed


@pytest.mark.parametrize("call", ["send", "service", "connect", "close"])
def test_calls_wait_for_each_other_without_the_gil(light: Sender, call: str) -> None:
    calls: dict[str, Callable[[], object]] = {
        "send": lambda: light.send(FRAME),
        "service": light.service,
        "connect": light.connect,
        "close": lambda: light.close(blackout=True),
    }
    assert_waits_without_the_gil(light._engine._test_hold_lock, calls[call])
    assert light.closed == (call == "close")


def test_nothing_follows_the_dark_picture_of_another_thread(light: Sender) -> None:
    started = threading.Event()
    refused: list[RuntimeError] = []

    def program() -> None:
        while not refused:
            try:
                light.send(FRAME)
                light.service()
            except RuntimeError as error:
                refused.append(error)
            started.set()

    thread = threading.Thread(target=program)
    thread.start()
    assert started.wait(SECONDS)
    light.close(blackout=True)
    thread.join(SECONDS)
    assert [str(error) for error in refused] == ["sender closed"]
    shown = pictures(light)
    first = shown.index(DARK)
    assert set(shown[:first]) == {FRAME} and set(shown[first:]) == {DARK}


def test_repr_names_the_light(name: str, light: Sender) -> None:
    assert repr(light) == f"{name}('192.0.2.10', {LEDS} LEDs)"


def test_all_but_the_light_is_named_and_has_a_default(name: str, light: Sender) -> None:
    parameters = inspect.signature(type(light)).parameters.values()
    named = [p for p in parameters if p.kind is p.KEYWORD_ONLY]
    others = [p for p in parameters if p.kind is not p.KEYWORD_ONLY]
    assert [p.name for p in others] == POSITIONAL.get(name, ["host", "pixel_count"])
    needed = {p.name for p in named if p.default is p.empty}
    assert needed == NEEDED.get(name, {}).keys()


def test_a_frame_of_another_size_is_named_in_leds_and_values(light: Sender) -> None:
    for frame in (bytes(900), np.zeros((300, 3)), np.zeros((300, 3), np.uint8)):
        with pytest.raises(
            ValueError, match=f"^{LEDS} LEDs need {LEDS * 3} values, not 900$"
        ):
            light.send(frame)
    assert sent(light) == []


def test_a_call_from_before_0_13_says_that_the_host_comes_first(
    name: str, light: Sender, monkeypatch: pytest.MonkeyPatch
) -> None:
    def no_lookup(host: str) -> str:
        raise AssertionError(f"looked up {host}")

    monkeypatch.setattr(socket, "gethostbyname", no_lookup)
    make: Callable[..., Sender] = type(light)
    for call in (
        lambda: make(300, destination=HOST),
        lambda: make(300, HOST),
        lambda: make(destination=HOST, pixel_count=100),
    ):
        with pytest.raises(TypeError, match="host"):
            call()


def test_a_setting_outside_its_range_is_refused(name: str) -> None:
    if "pixel_count" not in POSITIONAL.get(name, ["pixel_count"]):
        pytest.skip("its own tests have its settings")
    make: Callable[..., Sender] = functools.partial(
        getattr(led_protocols, name), **NEEDED.get(name, {})
    )
    for count in (0, -1, 2**32):
        with pytest.raises(ValueError, match="pixel_count must be between 1 and"):
            make(HOST, count)
    for count in (True, 1.0, "100"):
        with pytest.raises(TypeError, match="pixel_count must be an integer"):
            make(HOST, count)
    for port in (0, 65536):
        with pytest.raises(ValueError, match="port must be between 1 and 65535"):
            make(HOST, LEDS, port=port)
