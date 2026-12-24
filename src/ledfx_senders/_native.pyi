from collections.abc import Sequence
from ipaddress import IPv4Address, IPv6Address
from typing import TypeAlias

from ledfx_senders._destination import SocketDestination

Span: TypeAlias = tuple[int, int, int, int]

def engine_info() -> dict[str, str]: ...

class _TestLockGate:
    def __init__(self) -> None: ...
    def wait_entered(self) -> None: ...
    def release(self) -> None: ...
    @property
    def timed_out(self) -> bool: ...

class PacketBanks:
    def __init__(
        self, templates: Sequence[bytes], spans: Sequence[Span], count: int
    ) -> None: ...
    def update(self, frame: object) -> None: ...
    def snapshot(self, staging: bool = False) -> tuple[bytes, ...]: ...
    def capacities(self) -> list[int]: ...

class Engine:
    def __init__(
        self,
        templates: Sequence[bytes],
        spans: Sequence[Span],
        count: int,
        destinations: Sequence[SocketDestination],
        sync: bytes,
        discovery: Sequence[bytes],
        broadcast: bool = False,
    ) -> None: ...
    @staticmethod
    def _test_engine(
        templates: Sequence[bytes],
        spans: Sequence[Span],
        count: int,
        destinations: Sequence[SocketDestination],
        sync: bytes,
        discovery: Sequence[bytes],
        mode: str,
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        broadcast: bool = False,
    ) -> Engine: ...
    def _test_broadcast(self) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def _test_loopback_multicast(self) -> None: ...
    def send(self, frame: object, now: float) -> None:
        """Send one frame and a sync packet.

        Raises ConnectionRefusedError when a unicast receiver's port is closed,
        and OSError with errno EHOSTUNREACH or ENETUNREACH when its host or
        network cannot be reached. Multicast reports neither. A multicast sync
        that cannot go out is counted in counters(), not raised.
        """

    def service(self, now: float) -> None:
        """Send discovery and a due refresh. Raises the errors send raises.

        A discovery that cannot go out is counted in counters(), not raised.
        """
    def close(self, blackout: bool, now: float) -> None: ...
    @property
    def closed(self) -> bool: ...
    def counters(self) -> tuple[int, int, int]: ...
    def transport_info(self) -> tuple[str, int, int, int]: ...
    def cleanup_error(self) -> str | None: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def committed_copy(self) -> list[bytes]: ...

class PacketEngine:
    def __init__(
        self,
        protocol: str,
        count: int,
        destination: SocketDestination,
        identifier: int,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
    ) -> None: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def send(self, frame: object) -> None:
        """Send one frame.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def close(self) -> None: ...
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
    ) -> None: ...
    def send(self, frame: object, kind: int, now: float) -> None:
        """Send one frame.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def close(self) -> None: ...
    @property
    def closed(self) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def counters(self) -> tuple[int, int, int]: ...
    def frame_counters(self) -> tuple[int, int, int]: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def committed_copy(self) -> list[bytes]: ...
    def transport_info(self) -> tuple[str, int, int, int]: ...

class ArtNetEngine:
    def __init__(
        self,
        pixels: int,
        destination: SocketDestination,
        universe: int,
        packet_size: int,
        even_packet_size: bool,
        dmx_start_address: int,
        pixels_per_device: int,
        pre_amble: bytes,
        post_amble: bytes,
        rgb_order: str,
        white_mode: str,
        broadcast: bool,
        mode: str = "socket",
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
    ) -> None: ...
    def send(self, frame: object, kind: int) -> None:
        """Send one frame.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached. A broadcast reports neither.
        """
    def close(self, blackout: bool = True) -> None: ...
    @property
    def closed(self) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def _test_broadcast(self) -> bool: ...
    def counters(self) -> tuple[int, int, int]: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def committed_copy(self) -> list[bytes]: ...
    def transport_info(self) -> tuple[str, int, int, int]: ...
    def cleanup_error(self) -> str | None: ...

def encode_adalight(frame: object, kind: int, count: int, order: str) -> bytes: ...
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
    ) -> None: ...
    def send(self, frame: object) -> None:
        """Send one frame.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def close(self) -> None: ...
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
        source_pixels: tuple[int, ...],
        channel_order: tuple[int, ...],
        mode: str = "socket",
    ) -> None: ...
    def send(self, frame: object, kind: int) -> None:
        """Send one frame.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def set_token(self, token: bytes) -> None: ...
    def close(self) -> None: ...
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
        source_pixels: tuple[int | None, ...],
        mode: str = "socket",
    ) -> None: ...
    def send(self, frame: object, kind: int) -> bool:
        """Send one frame, or drop it and return False if the light is behind.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached.
        """
    def close(self) -> None: ...
    @property
    def closed(self) -> bool: ...
    def captures(self) -> list[tuple[bytes, str]]: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...

class RGBGather:
    def __init__(self, indices: tuple[int, ...]) -> None: ...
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
        connect_timeout: float,
        send_timeout: float,
        close_timeout: float,
    ) -> None: ...
    def connect(self) -> None: ...
    def send(self, frame: object, kind: int) -> None: ...
    def service(self) -> None: ...
    def close(self) -> None: ...
    @property
    def connected(self) -> bool: ...
    @property
    def closed(self) -> bool: ...
    def _test_hold_lock(self, gate: _TestLockGate) -> None: ...
    def _test_hold_after_finish(self, gate: _TestLockGate) -> None: ...
    def _test_has_client(self) -> bool: ...
    def _test_send_after_snapshot(
        self, frame: object, kind: int, gate: _TestLockGate
    ) -> None: ...
