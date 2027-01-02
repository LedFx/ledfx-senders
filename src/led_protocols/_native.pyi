from collections.abc import Callable, Sequence
from ipaddress import IPv4Address, IPv6Address

from led_protocols._destination import SocketDestination

def engine_info() -> dict[str, str]: ...

# What ends in _common takes a frame that needs nothing from Python: a contiguous array of
# NumPy's own class with uint8, float32 or float64, or a bytes, bytearray or memoryview, of
# the right size. For another it does nothing, and says so with False or None.
def common_pixels(frame: object, channels: int, limit: int) -> tuple[int, int] | None:
    """The numeric kind and the number of LEDs of such a frame, of at most limit LEDs."""

class _TestLockGate:
    def __init__(self) -> None: ...
    def wait_entered(self) -> None: ...
    def release(self) -> None: ...
    @property
    def timed_out(self) -> bool: ...

class EnginePart:
    def fill(self, frame: object) -> None:
        """Put a frame into the next picture. Sends nothing."""
    def send(self, frame: object) -> bool:
        """Fill, and send the picture with no other call in between.

        False if it was left out as unchanged.

        Raises ConnectionRefusedError when a unicast receiver's port is closed,
        and OSError with errno EHOSTUNREACH or ENETUNREACH when its host or
        network cannot be reached. Multicast reports neither. A multicast sync
        that cannot go out is counted in counters(), not raised.
        """

    def fill_common(self, frame: object) -> bool: ...
    def send_common(self, frame: object) -> bool | None: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def remove(self, discovery: Sequence[bytes]) -> str | None:
        """Take the part out. Gives the error if its channels can't go dark yet."""

class Engine:
    def __init__(
        self,
        destination: SocketDestination | None,
        sync: bytes,
        broadcast: bool = False,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def add(
        self,
        universe: int,
        templates: Sequence[bytes],
        destinations: Sequence[SocketDestination],
        discovery: Sequence[bytes],
        count: int,
        universe_size: int = 512,
        start_channel: int = 1,
        pixels_per_device: int = 0,
        pre_amble: bytes = b"",
        post_amble: bytes = b"",
        color_order: str = "RGB",
        white_mode: str | None = None,
    ) -> EnginePart: ...
    def _test_broadcast(self) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def _test_loopback_multicast(self) -> None: ...
    def send(self) -> bool:
        """Send one picture of all parts and a sync packet.

        False if there is none yet, or nothing new.

        Raises ConnectionRefusedError when a unicast receiver's port is closed,
        and OSError with errno EHOSTUNREACH or ENETUNREACH when its host or
        network cannot be reached. Multicast reports neither. A multicast sync
        that cannot go out is counted in counters(), not raised.
        """

    def connect(self) -> None: ...
    def service(self, now: bool = False) -> bool:
        """Announce the universes, and send the newest picture again, if that is due or
        with now.

        Raises as send. An announcement that cannot go out is counted in counters().
        """
    def close(self, blackout: bool) -> str | None:
        """Gives the error if the end of the streams can't go out."""
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def counters(self) -> tuple[int, int, int]: ...
    def transport_info(self) -> tuple[str, int, int, int]: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def committed_copy(self) -> list[bytes]: ...

class PacketEngine:
    def __init__(
        self,
        protocol: str,
        pixels: int,
        destination: SocketDestination,
        identifier: int,
        color_order: str = "RGB",
        white_mode: str | None = None,
        service_interval: float | None = None,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def send(self, frame: object) -> None:
        """Send one frame.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def send_common(self, frame: object) -> bool: ...
    def connect(self) -> None: ...
    def service(self, now: bool = False) -> bool:
        """Send the newest picture again if that is due. Raises as send."""
    def close(self, blackout: bool) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def counters(self) -> tuple[int, int, int]: ...
    def transport_info(self) -> tuple[str, int, int, int]: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def committed_copy(self) -> list[bytes]: ...

class StatefulEngine:
    def __init__(
        self,
        protocol: str,
        pixels: int,
        destination: SocketDestination,
        mode_name: str,
        paths: list[bytes],
        timeout: int,
        minimise: bool,
        interval: float | None,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        color_order: str = "RGB",
        white_mode: str | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def send(self, frame: object) -> bool:
        """Send one frame. Returns False when it is suppressed as unchanged.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def send_common(self, frame: object) -> bool | None: ...
    def connect(self) -> None: ...
    def service(self, now: bool = False) -> bool:
        """Send the newest picture again if that is due. Raises as send."""
    def close(self, blackout: bool) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def counters(self) -> tuple[int, int, int]: ...
    def frame_counters(self) -> tuple[int, int, int]: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def committed_copy(self) -> list[bytes]: ...
    def transport_info(self) -> tuple[str, int, int, int]: ...

class ArtNetEnginePart:
    def fill(self, frame: object) -> None:
        """Put a frame into the next picture. Sends nothing.

        One with the bytes to send, in color order and with white, goes in as it is.
        """
    def send(self, frame: object) -> None:
        """Fill, and send the picture with no other call in between.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached. A broadcast reports neither.
        """
    def fill_common(self, frame: object) -> bool: ...
    def send_common(self, frame: object) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def remove(self) -> str | None:
        """Take the part out. Gives the error if its channels can't go dark yet."""

class ArtNetEngine:
    def __init__(
        self,
        destination: SocketDestination,
        broadcast: bool,
        sync: bool = False,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def add(
        self,
        count: int,
        by_led: bool,
        universe: int,
        universe_size: int,
        even_packet_size: bool = True,
        start_channel: int = 1,
        pixels_per_device: int = 0,
        pre_amble: bytes = b"",
        post_amble: bytes = b"",
        color_order: str = "RGB",
        white_mode: str | None = None,
    ) -> ArtNetEnginePart: ...
    def send(self) -> bool:
        """Send one picture of all parts. False if there is none yet.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached. A broadcast reports neither.
        """
    def connect(self) -> None: ...
    def service(self, now: bool = False) -> bool:
        """Send the newest picture again if that is due. Raises as send."""
    def close(self, blackout: bool) -> str | None:
        """Gives the error if the dark picture can't go out."""
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def _test_broadcast(self) -> bool: ...
    def counters(self) -> tuple[int, int, int]: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def committed_copy(self) -> list[bytes]: ...
    def transport_info(self) -> tuple[str, int, int, int]: ...

def encode_adalight(frame: object, kind: int, count: int, order: str) -> bytes: ...
def encode_awa(
    frame: object,
    kind: int,
    count: int,
    order: str,
    white: str | None,
    calibration: tuple[int, int, int, int] | None,
) -> bytes: ...
def encode_openrgb(frame: object, kind: int, count: int, device_id: int) -> bytes: ...
def encode_hue(
    frame: object,
    kind: int,
    count: int,
    identifier: bytes,
    ids: tuple[int, ...],
    sequence: int,
) -> bytes: ...
def encode_govee(frame: object, kind: int, count: int, stretch: bool) -> bytes: ...
def encode_yeelight(
    frame: object, kind: int, method: str, message_id: int, off_for_black: bool
) -> bytes: ...
def encode_nanoleaf_anim_data(
    frame: object, kind: int, count: int, version: int, ids: tuple[int, ...]
) -> str: ...

class NanoleafEngine:
    def transport_info(self) -> tuple[str, int, int, int]: ...
    def __init__(
        self,
        destination: SocketDestination,
        version: int,
        ids: tuple[int, ...],
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
    ) -> None: ...
    def send(self, frame: object) -> None:
        """Send one frame.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def send_common(self, frame: object) -> bool: ...
    def connect(self) -> None: ...
    def service(self, now: bool = False) -> bool: ...
    def close(self, blackout: bool) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def counters(self) -> tuple[int, int, int]: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def committed_copy(self) -> list[bytes]: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...

class TwinklyEngine:
    def __init__(
        self,
        destination: SocketDestination,
        version: int,
        token: bytes,
        pixel_count: int,
        source_pixels: tuple[int, ...] | None,
        channels: int,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def send(self, frame: object) -> None:
        """Send one frame.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def send_common(self, frame: object) -> bool: ...
    def set_token(self, token: bytes) -> None: ...
    def connect(self) -> None: ...
    def service(self, now: bool = False) -> bool: ...
    def close(self, blackout: bool) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...

class LifxEngine:
    def __init__(
        self,
        destination: SocketDestination,
        serial: bytes,
        source: int,
        tile_size: tuple[int, int] | None,
        pixel_count: int,
        source_pixels: tuple[int | None, ...] | None,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def send(self, frame: object) -> bool:
        """Send one frame, or drop it and return False if the light is behind.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def send_common(self, frame: object) -> bool | None: ...
    def connect(self) -> None: ...
    def service(self, now: bool = False) -> bool: ...
    def close(self, blackout: bool) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...

class WizEngine:
    def __init__(
        self,
        destination: SocketDestination,
        run_widths: tuple[int, ...] | None,
        scene: int,
        min_dimming: int,
        off_for_black: bool,
        key: bytes | None,
        frames_per_second: int,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def send(self, frame: object) -> bool:
        """Send one frame, or return False if it is too soon or nothing changed.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def send_common(self, frame: object) -> bool | None: ...
    def connect(self) -> None: ...
    def service(self, now: bool = False) -> bool: ...
    def close(self, blackout: bool) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    @property
    def refusal(self) -> int | None: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...

class YeelightEngine:
    def __init__(
        self,
        destination: SocketDestination,
        method: str,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def send(self, frame: object) -> bool:
        """Send one frame, or return False if the lamp shows it or just had another.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def send_common(self, frame: object) -> bool | None: ...
    def connect(self) -> bool:
        """Ask for a session if there is none. Returns whether there is one."""
    def service(self, now: bool = False) -> bool: ...
    def _test_answer(self, answer: bytes) -> None: ...
    def close(self, blackout: bool) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...

class DmxUsbProEnginePart:
    def fill(self, frame: object) -> None:
        """Put a frame into the next picture."""

    def fill_common(self, frame: object) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def remove(self) -> None:
        """Take the part out. The next picture has its channels dark."""

class DmxUsbProEngine:
    def __init__(self, dark: Sequence[bytes]) -> None: ...
    def add(
        self,
        count: int,
        port: int,
        start_channel: int,
        pixels_per_device: int,
        pre_amble: bytes,
        post_amble: bytes,
        color_order: str,
        white_mode: str | None,
    ) -> DmxUsbProEnginePart: ...
    def encode(self) -> bytes: ...
    def blackout(self) -> bytes: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...

class RGBGather:
    def __init__(self, indices: tuple[int, ...], color_order: str) -> None: ...
    def encode(self, frame: object, kind: int) -> bytes: ...

class HueEngine:
    def __init__(
        self,
        destination: str | IPv4Address | IPv6Address,
        port: int,
        identity: bytes,
        key: bytes,
        identifier: bytes,
        ids: bytes,
        sequence: int,
        send_timeout: float,
        close_timeout: float,
        clock: Callable[[], float] | None = None,
    ) -> None: ...
    def connect(self, timeout: float = 5.0) -> None: ...
    def send(self, frame: object) -> None: ...
    def send_common(self, frame: object) -> bool: ...
    def service(self, now: bool = False) -> bool: ...
    def close(self, blackout: bool) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def _test_holds(self) -> tuple[bool, bool]:
        """Whether there is a session, and whether the key is still here."""
    def _test_send_after_snapshot(self, frame: object, gate: _TestLockGate) -> None: ...
