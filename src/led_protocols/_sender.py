"""What senders have in common: their class, and how the stateful ones work."""

import logging
import re
import sys
from abc import ABC, abstractmethod
from collections.abc import Callable, Generator
from contextlib import contextmanager
from contextvars import ContextVar
from dataclasses import dataclass
from ipaddress import IPv4Address, IPv6Address
from typing import (
    TYPE_CHECKING,
    ClassVar,
    Literal,
    Never,
    Protocol,
    Self,
    TypeAlias,
)

import numpy as np

from led_protocols import _native
from led_protocols._destination import SocketDestination, socket_destination
from led_protocols._validation import (
    _choice,
    _integer,
    _levels,
    _named_by_call,
    _seconds,
)
from led_protocols.frames import Frame

if sys.version_info >= (3, 12):
    from typing import override
else:

    def override(method: Callable[..., None]) -> Callable[..., None]:
        """Python 3.11 has none."""
        return method


_LOGGER = logging.getLogger("led_protocols")

Host: TypeAlias = str | IPv4Address
ColorOrder = Literal["RGB", "RBG", "GRB", "GBR", "BRG", "BGR"]
WhiteMode = Literal["zero", "brighter", "accurate", "given"]


@dataclass(frozen=True)
class Wire:
    """For tests: what senders do with their datagrams, and the time they go by.

    mode is "socket", "capture", which keeps the datagrams, or "discard". receiver is an
    address of this computer that gets them in place of the host. clock gives seconds.
    """

    mode: str = "socket"
    backend: str = "batched"
    batch_size: int = 64
    receiver: SocketDestination | None = None
    clock: Callable[[], float] | None = None


_NETWORK = Wire()
_wire: ContextVar[Wire] = ContextVar("_wire", default=_NETWORK)


@contextmanager
def _on_wire(wire: Wire) -> Generator[None]:
    """For tests: the senders made in this block use the wire."""
    before = _wire.set(wire)
    try:
        yield
    finally:
        _wire.reset(before)


def _light_colors(color_order: ColorOrder, white_mode: WhiteMode | None) -> None:
    _choice(color_order, "color_order", ColorOrder)
    if white_mode is not None:
        _choice(white_mode, "white_mode", WhiteMode)


class _Engine(Protocol):
    def connect(self) -> object: ...
    def service(self, now: bool = False) -> bool: ...
    def close(self, blackout: bool) -> str | None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def _test_hold_lock(self, gate: _native._TestLockGate) -> None: ...


@_named_by_call
class _Output(ABC):
    """The way to one light, a broadcast address or the multicast groups.

    Threads can share it: its calls wait for each other.
    """

    service_interval: float | None = None
    # None for the multicast groups.
    _host: Host | IPv6Address | None

    if TYPE_CHECKING:
        # Read-only, so that each sender can name its own engine.
        @property
        def _engine(self) -> _Engine: ...

    def __new__(cls, *arguments: object, **settings: object) -> Self:
        # Before the other arguments: calls from before 0.13 began with the count, or had
        # another name for the host.
        # A constructor of the program's own may take anything.
        its_own = not cls.__init__.__module__.startswith("led_protocols.")
        host = arguments[0] if arguments else settings.get("host")
        if its_own or isinstance(host, (str, IPv4Address, IPv6Address)):
            return super().__new__(cls)
        wrong = "host is missing"
        if arguments or "host" in settings:
            wrong = f"host must be a str or IPv4Address, not {type(host).__name__}"
        raise TypeError(f"{cls.__name__} takes the light's address first: {wrong}")

    if not TYPE_CHECKING:

        def __getattr__(self, name: str) -> Never:
            """Only for what is missing: a class of the program's own can forget it."""
            if "_engine" not in vars(self) and re.match("_[a-z]", name):
                raise RuntimeError(
                    f"{type(self).__name__} has to call super().__init__() first"
                )
            raise AttributeError(
                f"{type(self).__name__!r} object has no attribute {name!r}",
                name=name,
                obj=self,
            )

    def connect(self, timeout: float = 5.0) -> None:
        """Open the way to the light, as the first send does too.

        Only Hue and Yeelight have a session. There connect() waits for the light, for
        timeout seconds at most, and then raises TimeoutError. With 0 it doesn't wait.
        send() doesn't do this by itself. When the session has ended, connect() opens a
        new one.
        """
        _seconds(timeout, "timeout")
        self._engine.connect()

    def service(self, *, now: bool = False) -> None:
        """Keep the light awake: send the newest frame again if that is due.

        Call it once in service_interval, or more often. It is due after four fifths of
        that since a frame went out. One that send() could not send goes out at once, and
        one that it had to drop as soon as the light can take it.

        With now it is due in any case, for a light that somebody else has sent something.
        If the light can't take it yet, a later send() or service() sends it.

        Does nothing before the first frame and after close(). Raises what send raises.
        """
        self._engine.service(now)

    def close(self, *, blackout: bool = False) -> None:
        """Wait for a call of another thread, and end the sender for good.

        The light keeps what it shows. With blackout it gets one dark picture first, and
        an error about that is not raised.
        """
        self._log_unsent(self._engine.close(blackout))

    def _log_unsent(self, error: str | None) -> None:
        if error:
            _LOGGER.warning(
                "%s: its last packets did not go out: %s", type(self).__name__, error
            )

    @property
    def connected(self) -> bool:
        return self._engine.connected

    @property
    def closed(self) -> bool:
        return self._engine.closed

    def __enter__(self) -> Self:
        try:
            self.connect()
        except BaseException:
            self.close()
            raise
        return self

    def __exit__(self, *_: object) -> None:
        self.close()

    def __repr__(self) -> str:
        name = type(self).__name__
        if "_engine" not in vars(self):
            return f"<{name} without an engine>"
        what = self._what()
        if self._host is None:
            return f"{name}.multicast({what})"
        return f"{name}({str(self._host)!r}, {what})"

    @abstractmethod
    def _what(self) -> str:
        """What it sends to, for repr()."""


class Sender(_Output):
    """Sends frames to one light. Threads can share it: its calls wait for each other.

    with connects it, and closes it at the end:

        with DDPSender("192.0.2.10", 100) as light:
            light.send(frame)

    pixel_count is the number of LEDs in a frame. service_interval is how often, in
    seconds, service() has to be called at least, or None if the light needs no service.
    """

    pixel_count: int

    @abstractmethod
    def send(self, frame: Frame) -> bool:
        """Send one frame. Returns whether something went out.

        Raises ConnectionRefusedError when the light's port is closed, and OSError
        with errno EHOSTUNREACH or ENETUNREACH when its host or network cannot be
        reached. The frame is then not, or not completely, sent. The OS may notice only
        on a later send, so one that succeeds does not prove that the light is there,
        and the first after it is back can still raise.
        """

    def _what(self) -> str:
        return f"{self.pixel_count} LED{'s' if self.pixel_count > 1 else ''}"


def _whole_frame(frame: Frame, leds: int, channels: int, *, rows: bool) -> Frame:
    """A frame as the engines take it. With rows, an array has one for each LED.

    With one channel for each, they are no LEDs but the channels of a raw universe.
    """
    if isinstance(frame, (bytes, bytearray, memoryview)):
        view = memoryview(frame)
        if not view.c_contiguous or view.format != "B":
            raise ValueError("a memoryview must have contiguous unsigned bytes")
        size = view.nbytes
    elif isinstance(frame, np.ndarray):
        size = frame.size
    else:
        raise TypeError("frame must be an ndarray or byte buffer")
    if size != leds * channels:
        what = "channel" if channels == 1 else "LED"
        need = f"1 {what} needs" if leds == 1 else f"{leds} {what}s need"
        raise ValueError(f"{need} {leds * channels} values, not {size}")
    if not isinstance(frame, np.ndarray):
        return frame
    if rows and frame.shape != (leds, channels):
        raise ValueError(
            f"an array for {leds} LEDs has the shape ({leds}, {channels}), "
            f"not {frame.shape}"
        )
    return _levels(frame)[0]


@_named_by_call
class _PacketSender(Sender):
    """DDP and OPC: every frame is a picture of its own."""

    _engine: _native.PacketEngine
    _protocol: ClassVar[Literal["ddp", "opc"]]
    _channels: int

    def _open(
        self,
        host: Host,
        pixel_count: int,
        most: int,
        port: int,
        identifier: int,
        color_order: ColorOrder = "RGB",
        white_mode: WhiteMode | None = None,
    ) -> None:
        _light_colors(color_order, white_mode)
        _integer(pixel_count, "pixel_count", 1, most)
        _integer(port, "port", 1, 65535)
        self._host = host
        self.pixel_count = pixel_count
        self._channels = 4 if white_mode == "given" else 3
        wire = _wire.get()
        self._engine = _native.PacketEngine(
            self._protocol,
            pixel_count,
            socket_destination(host, port),
            identifier,
            color_order,
            white_mode,
            self.service_interval,
            wire.mode,
            wire.backend,
            wire.batch_size,
            wire.receiver,
            wire.clock,
        )

    def send(self, frame: Frame) -> bool:
        """Send one frame. Always True: each frame goes out. See Sender.send()."""
        if not self._engine.send_common(frame):
            rows = self._protocol == "opc"
            self._engine.send(
                _whole_frame(frame, self.pixel_count, self._channels, rows=rows)
            )
        return True


@_named_by_call
class _StatefulSender(Sender):
    """UDP realtime and OSC: they know the last frame and can leave out its repeat."""

    _engine: _native.StatefulEngine
    _protocol: ClassVar[Literal["realtime", "osc"]]
    _channels: int

    def _open(
        self,
        host: Host,
        pixel_count: int,
        port: int,
        kind: str,
        keepalive_interval: float | None,
        *,
        paths: list[bytes] | None = None,
        timeout: int = 1,
        skip_unchanged: bool = True,
        color_order: ColorOrder = "RGB",
        white_mode: WhiteMode | None = None,
    ) -> None:
        _integer(port, "port", 1, 65535)
        self._host = host
        self.pixel_count = pixel_count
        self.service_interval = keepalive_interval
        self._channels = 4 if white_mode == "given" else 3
        wire = _wire.get()
        self._engine = _native.StatefulEngine(
            self._protocol,
            pixel_count,
            socket_destination(host, port),
            kind,
            paths or [],
            timeout,
            skip_unchanged,
            keepalive_interval,
            wire.mode,
            wire.backend,
            wire.batch_size,
            wire.receiver,
            color_order,
            white_mode,
            wire.clock,
        )

    def send(self, frame: Frame) -> bool:
        """Send one frame. False if it was left out as unchanged. See Sender.send().

        Frames are compared by their original levels, also those of different dtypes.
        After an error every frame counts as new.
        """
        sent = self._engine.send_common(frame)
        if sent is None:
            sent = self._engine.send(
                _whole_frame(frame, self.pixel_count, self._channels, rows=True)
            )
        return sent
