"""Owned LIFX UDP session for strips and tiles, paced by acknowledgements."""

from ipaddress import IPv4Address, IPv6Address
from typing import Self

from ledfx_senders import _native
from ledfx_senders._destination import socket_destination
from ledfx_senders._validation import _integer
from ledfx_senders.encoders import _rgb
from ledfx_senders.frames import Frame

MAX_PIXELS = 1_000_000


class LifxSender:
    """Frames for one LIFX strip or tile device, over UDP.

    ``tile_size`` is the ``(width, height)`` of each tile, or None for a strip,
    which must support extended multizone messages. ``source_pixels`` has the
    frame's pixel for each LED, in the light's own order (tile by tile, row by
    row), or None for an LED that stays dark. It may name a pixel twice and leave
    pixels out.

    ``serial`` is the light's 6 bytes. ``source`` names this sender to the light,
    which copies it into its answers: choose one at random, above 1.

    Finite levels clamp to 0..255, then truncate. They go out as hue, saturation
    and brightness at 3500 kelvin, without a fade. Finding the light, its power
    and its layout stay with the caller.
    """

    def __init__(
        self,
        *,
        destination: str | IPv4Address | IPv6Address,
        port: int = 56700,
        serial: bytes,
        source: int,
        tile_size: tuple[int, int] | None,
        pixel_count: int,
        source_pixels: tuple[int | None, ...],
    ) -> None:
        self._setup(
            destination,
            port,
            serial,
            source,
            tile_size,
            pixel_count,
            source_pixels,
            "socket",
        )

    def _setup(
        self,
        destination: str | IPv4Address | IPv6Address,
        port: int,
        serial: bytes,
        source: int,
        tile_size: tuple[int, int] | None,
        pixel_count: int,
        source_pixels: tuple[int | None, ...],
        mode: str,
    ) -> None:
        _integer(port, "port", 1, 65535)
        if not isinstance(serial, bytes):
            raise TypeError("serial must be bytes")
        if len(serial) != 6:
            raise ValueError("serial must be 6 bytes")
        _integer(source, "source", 2, 2**32 - 1)
        if tile_size is not None:
            if not isinstance(tile_size, tuple):
                raise TypeError("tile_size must be an immutable tuple")
            if len(tile_size) != 2:
                raise ValueError("tile_size must be a width and a height")
            _integer(tile_size[0], "tile width", 1, 64)
            _integer(tile_size[1], "tile height", 1, 255)
        _integer(pixel_count, "pixel_count", 1, MAX_PIXELS)
        if not isinstance(source_pixels, tuple):
            raise TypeError("source_pixels must be an immutable tuple")
        for pixel in source_pixels:
            if pixel is not None:
                _integer(pixel, "source pixel", 0, pixel_count - 1)
        self._pixel_count = pixel_count
        self._engine = _native.LifxEngine(
            socket_destination(destination, port),
            serial,
            source,
            tile_size,
            pixel_count,
            source_pixels,
            mode,
        )

    @classmethod
    def _test_sender(
        cls,
        *,
        destination: str | IPv4Address | IPv6Address = "127.0.0.1",
        port: int = 56700,
        serial: bytes,
        source: int,
        tile_size: tuple[int, int] | None,
        pixel_count: int,
        source_pixels: tuple[int | None, ...],
        mode: str = "capture",
    ) -> Self:
        sender = cls.__new__(cls)
        sender._setup(
            destination,
            port,
            serial,
            source,
            tile_size,
            pixel_count,
            source_pixels,
            mode,
        )
        return sender

    def send(self, frame: Frame) -> bool:
        """Send one frame, of ``pixel_count`` pixels.

        Returns False when the light is behind: it has yet to acknowledge two
        frames of the last second. The frame is then dropped. Send the next one as
        usual.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached. The OS reports these on a later send than the one that
        found the receiver gone, and once each: a send after the receiver is back
        succeeds.
        """
        normalized, kind, count = _rgb(frame, self._pixel_count, "clip")
        if count != self._pixel_count:
            raise ValueError("frame must have the configured number of pixels")
        return self._engine.send(normalized, kind)

    def close(self) -> None:
        self._engine.close()

    @property
    def closed(self) -> bool:
        return self._engine.closed
