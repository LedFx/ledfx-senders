"""Yeelight's messages as a lamp shows them, the pace, the session and UDP ownership."""

import contextlib
import json
import socket
import time
from collections.abc import Callable, Iterator
from concurrent.futures import ThreadPoolExecutor
from itertools import pairwise

import numpy as np
import pytest
from busy_engine import assert_waits_without_the_gil
from colors import DTYPES, captured, sent
from hypothesis import given
from hypothesis import strategies as st
from numpy.typing import NDArray
from reference.yeelight.simulator import YeelightLamp, YeelightMusic
from test_reference_yeelight import open_session, recorded

from led_protocols import YeelightSender
from led_protocols._sender import Wire
from led_protocols._validation import YeelightMethod
from led_protocols.encoders import encode_yeelight

TOKEN = "1420cc0cfd377cf441181585db77611c"
SESSION = "udp_sess_new udp_sess_keep_alive"
LAMPS: dict[YeelightMethod, str] = {
    "set_scene": f"set_power set_bright set_rgb set_scene {SESSION}",
    "bg_set_scene": f"set_power bg_set_power bg_set_rgb bg_set_scene {SESSION}",
    "bg_set_rgb": f"set_power bg_set_power bg_set_bright bg_set_rgb {SESSION}",
}
BLACK = (0, 0, 0)

Color = tuple[int, int, int]
LEVELS = st.integers(0, 255)
COLORS = st.tuples(LEVELS, LEVELS, LEVELS) | st.sampled_from(
    [BLACK, (1, 0, 0), (0, 2, 3), (255, 255, 255)]
)


def lamp_sender(
    method: YeelightMethod = "set_scene", now: Callable[[], float] = lambda: 0.0
) -> YeelightSender:
    """It keeps its datagrams."""
    wire = Wire(mode="capture", clock=now)
    return captured(lambda: YeelightSender("127.0.0.1", method=method), wire)


def ask(sender: YeelightSender) -> None:
    """Ask for a session, and don't wait for the answer."""
    with contextlib.suppress(TimeoutError):
        sender.connect(0)


class Setup:
    """A sender, the lamp it sends to, and the time of both."""

    def __init__(
        self,
        method: YeelightMethod,
        *,
        is_on: bool = True,
        dims_by_color: bool = False,
        deaf_for: float = 0.0,
    ) -> None:
        self.now = 100.0
        self.lamp = YeelightLamp(
            LAMPS[method],
            is_on=is_on,
            now=lambda: self.now,
            dims_by_color=dims_by_color,
            deaf_for=deaf_for,
        )
        self.sender = lamp_sender(method, lambda: self.now)
        self._delivered = 0
        self.connect()
        self.now += 1

    def connect(self) -> None:
        ask(self.sender)
        self.deliver()
        assert self.sender.connected

    def send(self, color: Color, is_lost: Callable[[], bool] = lambda: False) -> bool:
        went_out = self.sender.send(bytes(color))
        self.deliver(is_lost)
        return went_out

    def deliver(self, is_lost: Callable[[], bool] = lambda: False) -> None:
        """The new messages to the lamp, and its answers back."""
        for packet in self.new_packets():
            if not is_lost():
                self.lamp.receive(packet)
        for answer in self.lamp.answers:
            self.sender._engine._test_answer(answer)
        self.lamp.answers.clear()

    def new_packets(self) -> list[bytes]:
        packets = sent(self.sender)
        new = packets[self._delivered :]
        self._delivered = len(packets)
        return new

    @property
    def shown(self) -> tuple[int, ...]:
        """The light that the sender is for."""
        return self.lamp.leds[-1]


def methods(packets: list[bytes]) -> list[str]:
    return [str(json.loads(packet)["method"]) for packet in packets]


def is_close(shown: tuple[int, ...], color: Color) -> bool:
    """Brightness comes in steps of 1 percent, which are 2.55 levels."""
    if color == BLACK:
        return shown == BLACK
    return all(abs(a - b) <= 2 for a, b in zip(shown, color, strict=True))


@pytest.mark.parametrize("dims_by_color", [False, True])
@pytest.mark.parametrize("method", LAMPS)
@given(color=COLORS, is_on=st.booleans())
def test_the_lamp_shows_the_color(
    method: YeelightMethod, dims_by_color: bool, color: Color, is_on: bool
) -> None:
    """Right by both readings of what a dark color does."""
    setup = Setup(method, is_on=is_on, dims_by_color=dims_by_color)
    assert setup.send(color)
    assert is_close(setup.shown, color), setup.shown
    assert setup.lamp.refused == []


@pytest.mark.parametrize("method", LAMPS)
@given(frames=st.lists(st.tuples(COLORS, st.floats(0.001, 2)), max_size=40))
def test_the_lamp_follows_any_frames_at_any_pace(
    method: YeelightMethod, frames: list[tuple[Color, float]]
) -> None:
    setup = Setup(method)
    shown = None
    for color, pause in frames:
        if setup.send(color):
            shown = color
        if shown is not None:
            assert is_close(setup.shown, shown), (setup.shown, shown)
        setup.now += pause
    # Also none for being sent too often.
    assert setup.lamp.refused == []


@pytest.mark.parametrize("method", LAMPS)
@given(
    before=st.lists(COLORS, max_size=5),
    last=COLORS,
    losses=st.lists(st.booleans(), max_size=20),
)
def test_lost_messages_are_made_good(
    method: YeelightMethod, before: list[Color], last: Color, losses: list[bool]
) -> None:
    setup = Setup(method)
    lost = iter(losses)
    for color in before:
        setup.send(color, lambda: next(lost, False))
        setup.now += 0.2
    setup.send(last, lambda: next(lost, False))
    # The same color again and again, until nothing was lost for two refreshes.
    for _ in range(40):
        setup.now += 1.3
        setup.send(last, lambda: next(lost, False))
    assert is_close(setup.shown, last), setup.shown


def test_changing_colors_repair_a_lost_switch_on() -> None:
    """A lamp without scenes takes a color only while it is on."""
    setup = Setup("bg_set_rgb", is_on=False)
    setup.send((9, 9, 9), lambda: True)
    for frame in range(30):
        setup.now += 0.05
        setup.send((100 + frame, 0, 0))
    assert is_close(setup.shown, (129, 0, 0))


@pytest.mark.parametrize("dtype", [*DTYPES, "int64", ">f4", ">i2"])
def test_every_dtype_clamps_then_truncates(dtype: str) -> None:
    frame = np.array([[200.9, 100.2, 0.9]]).astype(dtype)
    for content in (frame, np.asfortranarray(frame), np.repeat(frame, 2, 1)[:, ::2]):
        setup = Setup("set_scene")
        assert setup.sender.send(content)
        setup.lamp.receive(setup.new_packets()[0])
        assert is_close(setup.shown, (200, 100, 0))
    if np.dtype(dtype).kind != "u":
        high, low = Setup("set_scene"), Setup("set_scene")
        assert high.sender.send(np.array([[-7, 300, 12]]).astype(dtype))
        assert low.sender.send(bytes([0, 255, 12]))
        assert json.loads(high.new_packets()[0]) == json.loads(low.new_packets()[0])


@pytest.mark.parametrize("kind", [bytes, bytearray, memoryview])
def test_every_buffer(kind: Callable[[bytes], bytes | bytearray | memoryview]) -> None:
    setup = Setup("set_scene")
    assert setup.sender.send(kind(bytes([1, 2, 255])))
    setup.lamp.receive(setup.new_packets()[0])
    assert is_close(setup.shown, (1, 2, 255))


def test_an_invalid_frame_sends_nothing() -> None:
    setup = Setup("set_scene")
    for frame in (
        np.array([[1, 2, np.nan]]),
        np.array([[1, 2, np.nan]], np.float32),
        np.zeros((0, 3)),
        np.zeros((2, 3)),
        np.zeros((1, 4)),
        bytes(2),
        bytes(6),
    ):
        with pytest.raises(ValueError):
            setup.sender.send(frame)
        with pytest.raises(ValueError):
            encode_yeelight(frame, method="set_scene")
    assert setup.new_packets() == []


MAKERS_TYPES: dict[int, YeelightMethod] = {
    0: "set_scene",
    1: "bg_set_rgb",
    2: "bg_set_scene",
}


@pytest.mark.parametrize("name", recorded())
def test_the_messages_are_those_of_the_makers_client(name: str) -> None:
    def content(sent: bytes | str) -> dict[str, object]:
        fields: dict[str, object] = json.loads(sent)
        del fields["id"]
        return fields

    steps = recorded()[name]
    theirs = [content(step["sent"]) for step in steps if "sent" in step]
    setup = Setup(MAKERS_TYPES[steps[0]["type"]])
    # 81 percent red, which the client was told to show first. The lamp's first token is
    # the recorded one.
    setup.sender.send(bytes([207, 0, 0]))
    *_, color = setup.new_packets()
    setup.now += 10
    setup.sender.send(bytes(3))
    alive, *_, off = setup.new_packets()
    other = lamp_sender()
    ask(other)
    (opening,) = sent(other)
    for ours in (opening, color, alive, off):
        assert content(ours) in theirs


def test_the_exact_messages() -> None:
    sender = lamp_sender("bg_set_scene")
    ask(sender)
    sender._engine._test_answer(
        b'{"id":1,"method":"udp_sess_token","params":{"token":"%s"}}' % TOKEN.encode()
    )
    sender.send(bytes([128, 64, 0]))
    assert sender._engine.captures() == [
        (b'{"id":1,"method":"udp_sess_new","params":[]}\r\n', "127.0.0.1:55444"),
        (
            (
                b'{"id":2,"method":"bg_set_scene",'
                b'"params":["color",16744448,50,0,"sudden"],'
                b'"token":"1420cc0cfd377cf441181585db77611c"}\r\n'
            ),
            "127.0.0.1:55444",
        ),
    ]


def test_connect_comes_first_and_no_frame_goes_out_before_the_answer() -> None:
    sender = lamp_sender()
    assert not sender.connected
    sender.service()
    for frame in (bytes([1, 2, 3]), np.array([[1, 2, 3]], ">f4")):
        with pytest.raises(RuntimeError, match=r"^call connect\(\) first$"):
            sender.send(frame)
    assert sent(sender) == []
    ask(sender)
    assert not sender.connected
    assert not sender.send(bytes([1, 2, 3]))
    sender.service()
    assert methods(sent(sender)) == ["udp_sess_new"]
    with pytest.raises(ValueError):
        sender.send(bytes(4))


def test_connect_gives_up_in_time_and_asks_once_a_second() -> None:
    # With a clock of its own.
    wire = Wire(mode="capture")
    sender = captured(lambda: YeelightSender("127.0.0.1", method="set_scene"), wire)
    start = time.monotonic()
    with pytest.raises(TimeoutError, match="LAN Control"):
        sender.connect(1.2)
    assert 1.2 <= time.monotonic() - start < 10
    assert methods(sent(sender)) == ["udp_sess_new"] * 2
    for timeout in (-1, float("nan"), float("inf")):
        with pytest.raises(ValueError, match="timeout"):
            sender.connect(timeout)
    for timeout in ("1", None, True):
        with pytest.raises(TypeError, match="timeout"):
            sender.connect(timeout)  # type: ignore[arg-type]


def test_the_lamp_comes_first() -> None:
    sender = lamp_sender()
    assert repr(sender) == "YeelightSender('127.0.0.1', 1 LED)"
    assert sender.service_interval == 1.5
    make: Callable[..., YeelightSender] = YeelightSender
    with pytest.raises(TypeError, match="host"):
        make(destination="127.0.0.1", method="set_scene")


def test_a_lamp_is_asked_at_most_once_a_second() -> None:
    now = 0.0
    sender = lamp_sender(now=lambda: now)
    for tick in range(500):  # 5 seconds
        now = tick / 100
        ask(sender)
        assert not sender.connected
    assert methods(sent(sender)) == ["udp_sess_new"] * 5


def test_connect_with_a_session_asks_for_no_other() -> None:
    setup = Setup("set_scene")
    for _ in range(5):
        setup.now += 1
        setup.sender.connect()
    assert setup.new_packets() == []


def test_close_ends_the_wait_of_connect() -> None:
    sender = lamp_sender()
    with ThreadPoolExecutor(max_workers=1) as pool:
        waiting = pool.submit(sender.connect, 60)
        until(lambda: bool(sent(sender)))
        sender.close()
        with pytest.raises(RuntimeError, match="sender closed"):
            waiting.result(timeout=30)
    assert not sender.connected


def test_a_steady_color_is_skipped_but_sent_again() -> None:
    setup = Setup("set_scene")
    sent_at = []
    for tick in range(600):  # 6 seconds at 100 frames a second
        if setup.send((10, 20, 30)):
            sent_at.append(tick)
        setup.now += 0.01
    assert len(sent_at) == 5
    assert all(120 <= b - a <= 121 for a, b in pairwise(sent_at))


@pytest.mark.parametrize("frames_per_second", [30, 60, 100, 144])
def test_changing_colors_keep_to_twenty_a_second(frames_per_second: int) -> None:
    setup = Setup("set_scene")
    frames = frames_per_second * 9
    went_out = 0
    for frame in range(frames):
        went_out += setup.send((255, frame % 256, 0))
        setup.now += 1 / frames_per_second
    assert 9 * 20 <= went_out <= 9 * 20 + 1
    assert setup.lamp.refused == []


def test_a_lamp_without_scenes_gets_no_more_messages_than_others() -> None:
    """Each frame changes the color and the brightness: two messages."""
    setup = Setup("bg_set_rgb")
    messages = 0
    for frame in range(900):  # 9 seconds
        setup.sender.send(bytes([55 + frame % 200, frame % 50, 0]))
        messages += len(setup.new_packets())
        setup.now += 0.01
    assert 9 * 20 <= messages <= 9 * 20 + 3


@pytest.mark.parametrize("method", LAMPS)
def test_black_is_off_and_stays_off(method: YeelightMethod) -> None:
    setup = Setup(method)
    setup.send((200, 0, 0))
    setup.now += 1
    setup.new_packets()
    assert setup.send(BLACK)
    assert setup.shown == BLACK
    assert not setup.lamp.is_on[method != "set_scene"]
    for _ in range(50):
        setup.now += 0.1
        setup.sender.send(bytes(BLACK))
        for packet in setup.new_packets():
            # A scene would switch it on for a moment.
            assert b'"off"' in packet or b"keep_alive" in packet
            setup.lamp.receive(packet)
    setup.send((0, 200, 0))
    assert is_close(setup.shown, (0, 200, 0))


@pytest.mark.parametrize("method", ["set_scene", "bg_set_scene"])
def test_a_lamp_that_ignores_off_after_a_color_is_dim_at_once(
    method: YeelightMethod,
) -> None:
    setup = Setup(method, deaf_for=1.05)
    for frame in range(40):
        setup.send((255, frame, 0))
        setup.now += 0.05
    start = setup.now
    setup.send(BLACK)
    assert sum(setup.shown) == 3  # blue, at 1 percent
    while setup.shown != BLACK:
        setup.now += 0.01
        setup.send(BLACK)
        assert sum(setup.shown) <= 3
    assert setup.now - start == pytest.approx(1.2, abs=0.02)


@pytest.mark.parametrize("has_frame", [False, True])
def test_service_keeps_the_session_and_the_color(has_frame: bool) -> None:
    setup = Setup("set_scene")
    if has_frame:
        assert setup.send((1, 200, 3))
    shown = setup.lamp.leds
    interval = setup.sender.service_interval
    assert interval == 1.5
    for call in range(50):
        setup.sender.service()
        new = methods(setup.new_packets())
        # The first call after 10 seconds.
        alive = call > 0 and call % 7 == 0
        again = has_frame and call > 0
        assert new == ["udp_sess_keep_alive"] * alive + ["set_scene"] * again
        setup.now += interval
    assert setup.lamp.leds == shown


def test_connected_is_false_once_two_keep_alives_have_no_answer() -> None:
    setup = Setup("set_scene")
    alive = []
    for tick in range(300):  # 30 seconds
        setup.sender.service()
        setup.now += 0.1
        alive.append(setup.sender.connected)
    # The second one goes out at 20 seconds, and its answer may take one.
    assert alive == [True] * 209 + [False] * 91
    # The lamp got them after all, and answers.
    setup.lamp.receive(setup.new_packets()[-1])
    setup.deliver()
    assert setup.sender.connected


def test_service_sends_the_newest_frame_when_the_pace_allows_it() -> None:
    setup = Setup("set_scene")
    assert setup.send((200, 0, 0))
    # One that is early may catch up.
    assert setup.send((0, 0, 200))
    assert not setup.send((0, 200, 0))
    setup.sender.service()
    assert setup.new_packets() == []
    setup.now += 0.05
    setup.sender.service()
    setup.deliver()
    assert is_close(setup.shown, (0, 200, 0))


@pytest.mark.parametrize("method", LAMPS)
@pytest.mark.parametrize("color", [(200, 0, 0), BLACK])
def test_service_now_tells_the_lamp_all_again_when_the_pace_allows_it(
    method: YeelightMethod, color: Color
) -> None:
    setup = Setup(method)
    setup.sender.service(now=True)
    assert setup.new_packets() == []
    setup.send((0, 0, 200))
    setup.now += 1
    # As if another program had then sent the first color again.
    assert setup.send(color, is_lost=lambda: True)
    setup.sender.service()
    setup.sender.service(now=True)
    setup.now += 0.5
    setup.sender.service()
    setup.deliver()
    assert is_close(setup.shown, color)
    setup.sender.service()
    assert setup.new_packets() == []


@pytest.mark.parametrize("method", LAMPS)
def test_a_blackout_switches_the_light_off_at_any_pace(method: YeelightMethod) -> None:
    for blackout in (False, True):
        setup = Setup(method)
        setup.send((200, 0, 0))
        setup.sender.close(blackout=blackout)
        setup.deliver()
        assert is_close(setup.shown, BLACK if blackout else (200, 0, 0))
        assert setup.lamp.is_on[method != "set_scene"] is not blackout
        assert setup.lamp.refused == []
    without_a_session = lamp_sender(method)
    ask(without_a_session)
    without_a_session.close(blackout=True)
    assert methods(sent(without_a_session)) == ["udp_sess_new"]


def test_a_lamp_that_forgot_the_session_gets_a_new_one() -> None:
    setup = Setup("set_scene")
    for _ in range(4):  # others, which push this session out
        open_session(setup.lamp)
    for second in range(22):
        setup.send((second, 200, 0))
        setup.now += 1
    assert not setup.sender.connected
    assert setup.lamp.leds == [(255, 255, 255)]
    assert set(setup.lamp.refused) == {"no session has this token"}
    setup.lamp.refused.clear()
    setup.connect()
    # The lamp gets the color again, without another send.
    setup.sender.service()
    setup.deliver()
    assert is_close(setup.shown, (21, 200, 0))
    assert setup.send((50, 200, 0))
    assert is_close(setup.shown, (50, 200, 0))
    assert setup.lamp.refused == []


def test_the_session_goes_on_until_the_new_one_is_here() -> None:
    setup = Setup("set_scene")
    for _ in range(3):  # without a word from the lamp
        setup.sender.service()
        setup.now += 10.5
    setup.new_packets()
    assert not setup.sender.connected
    ask(setup.sender)
    question = setup.new_packets()
    assert setup.send((200, 0, 0))
    assert is_close(setup.shown, (200, 0, 0))
    setup.lamp.receive(question[0])
    setup.now += 1
    assert setup.send((0, 200, 0))
    assert is_close(setup.shown, (0, 200, 0))
    assert setup.lamp.refused == []


@pytest.mark.parametrize("dims_by_color", [False, True])
@pytest.mark.parametrize("method", LAMPS)
@given(colors=st.lists(COLORS, min_size=1, max_size=20), size=st.integers(1, 200))
def test_the_music_mode_shows_the_color(
    method: YeelightMethod, dims_by_color: bool, colors: list[Color], size: int
) -> None:
    """The lines of many frames, in any pieces, without a pace."""
    lamp = YeelightLamp(LAMPS[method], is_on=False, dims_by_color=dims_by_color)
    music = YeelightMusic(lamp)
    lines = b"".join(
        encode_yeelight(bytes(color), method=method, message_id=number)
        for number, color in enumerate(colors, 1)
    )
    for start in range(0, len(lines), size):
        music.receive(lines[start : start + size])
    assert music.refused == []
    assert music.is_open
    if colors[-1] == BLACK:
        assert sum(music.leds[-1]) <= 3
    else:
        assert is_close(music.leds[-1], colors[-1])


@pytest.mark.parametrize("method", LAMPS)
def test_black_ends_the_music_mode_only_if_asked(method: YeelightMethod) -> None:
    music = YeelightMusic(YeelightLamp(LAMPS[method]))
    music.receive(encode_yeelight(bytes(3), method=method, off_for_black=True))
    assert music.leds[-1] == BLACK
    assert not music.is_open


def test_the_lines_of_the_music_mode() -> None:
    # As the specification has a scene, without the additions of the UDP session.
    assert encode_yeelight(bytes([0, 179, 0]), method="set_scene", message_id=7) == (
        b'{"id":7,"method":"set_scene","params":["color",65280,70]}\r\n'
    )
    assert encode_yeelight(bytes([0, 179, 0]), method="bg_set_rgb", message_id=7) == (
        b'{"id":7,"method":"bg_set_power","params":["on","sudden",0]}\r\n'
        b'{"id":7,"method":"bg_set_bright","params":[70,"sudden",0]}\r\n'
        b'{"id":7,"method":"bg_set_rgb","params":[65280,"sudden",0]}\r\n'
    )


@pytest.mark.parametrize(
    ("changes", "error"),
    [
        ({"message_id": 0}, ValueError),
        ({"message_id": 2**31}, ValueError),
        ({"message_id": True}, TypeError),
        ({"method": "set_rgb"}, ValueError),
        ({"off_for_black": 1}, TypeError),
    ],
)
def test_lines_that_cannot_be_are_refused(
    changes: dict[str, object], error: type[Exception]
) -> None:
    settings: dict[str, object] = {"method": "set_scene"}
    with pytest.raises(error):
        encode_yeelight(bytes(3), **(settings | changes))  # type: ignore[arg-type]


@pytest.mark.parametrize(
    ("changes", "error"),
    [
        ({"port": 0}, ValueError),
        ({"port": 65536}, ValueError),
        ({"method": "set_rgb"}, ValueError),
        ({"method": None}, ValueError),
    ],
)
def test_a_lamp_that_cannot_be_is_refused(
    changes: dict[str, object], error: type[Exception]
) -> None:
    settings: dict[str, object] = {"method": "set_scene"}
    with pytest.raises(error):
        YeelightSender("127.0.0.1", **(settings | changes))  # type: ignore[arg-type]


def test_the_token_is_in_no_repr_and_no_error(
    capfd: pytest.CaptureFixture[str],
) -> None:
    setup = Setup("set_scene")
    sender = setup.sender
    assert setup.send((1, 2, 3))
    token = json.loads(sent(sender)[-1])["token"]
    assert len(token) == 32
    texts = [repr(sender), str(sender), repr(sender._engine), repr(vars(sender))]
    with pytest.raises(ValueError) as wrong_frame:
        sender.send(bytes(4))
    sender.close()
    with pytest.raises(RuntimeError) as closed:
        sender.connect()
    texts += [repr(wrong_frame.value), repr(closed.value), *capfd.readouterr()]
    assert token not in "".join(texts)


@pytest.fixture
def receiver() -> Iterator[socket.socket]:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as lamp_socket:
        lamp_socket.bind(("127.0.0.1", 0))
        lamp_socket.settimeout(2)
        yield lamp_socket


def until(condition: Callable[[], bool]) -> None:
    give_up_at = time.monotonic() + 2
    while not condition():
        assert time.monotonic() < give_up_at


def test_a_session_over_a_real_socket(receiver: socket.socket) -> None:
    now = 0.0
    lamp = YeelightLamp(LAMPS["set_scene"], now=lambda: now)
    wire = Wire(clock=lambda: now)
    port = receiver.getsockname()[1]
    sender = captured(
        lambda: YeelightSender("127.0.0.1", method="set_scene", port=port), wire
    )

    def light_takes(messages: int) -> None:
        for _ in range(messages):
            packet, address = receiver.recvfrom(2048)
            lamp.receive_from(packet, address)
            if lamp.answers:
                receiver.sendto(lamp.answers.pop(), address)

    frames: list[NDArray[np.uint8]] = [
        np.array([[level, 255 - level, 0]], np.uint8) for level in range(100)
    ]
    try:
        assert not sender.connected
        with ThreadPoolExecutor(max_workers=1) as pool:
            waiting = pool.submit(sender.connect, 30)
            light_takes(1)
            waiting.result(timeout=30)
        assert sender.connected
        for number, frame in enumerate(frames):
            now += 1
            assert sender.send(frame)
            light_takes(2 if number > 0 and number % 10 == 0 else 1)
            assert sender.connected
            red, green, _ = (int(level) for level in frame[0])
            assert is_close(lamp.leds[0], (red, green, 0))
    finally:
        sender.close()
    assert lamp.refused == []
    sender.close()
    assert sender.closed
    with pytest.raises(RuntimeError):
        sender.send(frames[0])


def test_connected_never_raises_and_the_next_call_has_the_error(
    receiver: socket.socket,
) -> None:
    port = receiver.getsockname()[1]
    sender = YeelightSender("127.0.0.1", method="set_scene", port=port)
    receiver.close()
    calls: tuple[Callable[[], object], ...] = (
        lambda: sender.connect(0),
        lambda: sender.service(),
        lambda: sender.send(bytes(3)),
    )
    for call in calls:
        # It asks a closed port, and the answer to that is an error.
        sender = YeelightSender("127.0.0.1", method="set_scene", port=port)
        ask(sender)
        time.sleep(0.05)
        assert not sender.connected
        assert not sender.connected
        with pytest.raises(ConnectionRefusedError):
            call()
        sender.close()
    blocked = YeelightSender("127.0.0.1", method="set_scene", port=port)
    with pytest.raises(ConnectionRefusedError), blocked:
        raise AssertionError("the block ran")
    assert blocked.closed


@pytest.mark.parametrize(
    "operation", ["send", "connect", "connected", "service", "close"]
)
def test_contended_calls_release_the_gil(operation: str) -> None:
    sender = lamp_sender()
    ask(sender)
    calls: dict[str, Callable[[], object]] = {
        "send": lambda: sender.send(bytes(3)),
        "connect": lambda: ask(sender),
        "connected": lambda: sender.connected,
        "service": sender.service,
        "close": lambda: sender.close(blackout=True),
    }
    try:
        assert_waits_without_the_gil(
            sender._engine._test_hold_lock, lambda: calls[operation]()
        )
    finally:
        sender.close()
