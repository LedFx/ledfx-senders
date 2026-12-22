"""Owned Twinkly UDP session, with an immutable layout and a renewable token."""

from ipaddress import IPv4Address, IPv6Address
from typing import Self

from ledfx_senders import _native
from ledfx_senders._destination import socket_destination
from ledfx_senders._validation import _integer
from ledfx_senders.encoders import _pixels
from ledfx_senders.frames import Frame

MAX_PIXELS = 1_000_000


def _token(token: bytes) -> bytes:
    """Check a token without ever naming it in the error."""
    if not isinstance(token, bytes):
        raise TypeError("token must be bytes")
    if len(token) != 8:
        raise ValueError("token must be the 8 decoded bytes of the login's token")
    return token


class TwinklySender:
    """Real-time frames for one Twinkly light, over UDP.

    ``source_pixels`` has the frame's pixel for each LED, in the light's own
    order. It may name a pixel twice and leave pixels out. ``channel_order`` has
    the frame's channel for each byte of an LED: ``(0, 1, 2)`` for a light that
    takes R, G, B, and ``(3, 0, 1, 2)`` for one that takes W, R, G, B from an
    R, G, B, W frame. Its length is the number of channels of a pixel.

    The frame version depends on the light: 1 for generation I (at most 255
    LEDs), 2 for generation II up to firmware 2.4.6 (one datagram), 3 from
    firmware 2.4.14 (fragments of 900 bytes, at most 256 of them).

    Finite levels clamp to 0..255, then truncate. The login, the real-time mode,
    the pace and watching the light stay with the caller.
    """

    def __init__(
        self,
        *,
        destination: str | IPv4Address | IPv6Address,
        port: int = 7777,
        version: int,
        token: bytes,
        pixel_count: int,
        source_pixels: tuple[int, ...],
        channel_order: tuple[int, ...],
    ) -> None:
        self._setup(
            destination,
            port,
            version,
            token,
            pixel_count,
            source_pixels,
            channel_order,
            "socket",
        )

    def _setup(
        self,
        destination: str | IPv4Address | IPv6Address,
        port: int,
        version: int,
        token: bytes,
        pixel_count: int,
        source_pixels: tuple[int, ...],
        channel_order: tuple[int, ...],
        mode: str,
    ) -> None:
        _integer(version, "version", 1, 3)
        _integer(port, "port", 1, 65535)
        _integer(pixel_count, "pixel_count", 1, MAX_PIXELS)
        if not isinstance(source_pixels, tuple):
            raise TypeError("source_pixels must be an immutable tuple")
        for pixel in source_pixels:
            _integer(pixel, "source pixel", 0, pixel_count - 1)
        if not isinstance(channel_order, tuple):
            raise TypeError("channel_order must be an immutable tuple")
        for channel in channel_order:
            _integer(channel, "channel", 0, len(channel_order) - 1)
        self._pixel_count = pixel_count
        self._channels = len(channel_order)
        self._engine = _native.TwinklyEngine(
            socket_destination(destination, port),
            version,
            _token(token),
            pixel_count,
            source_pixels,
            channel_order,
            mode,
        )

    @classmethod
    def _test_sender(
        cls,
        *,
        destination: str | IPv4Address | IPv6Address = "127.0.0.1",
        port: int = 7777,
        version: int,
        token: bytes,
        pixel_count: int,
        source_pixels: tuple[int, ...],
        channel_order: tuple[int, ...],
        mode: str = "capture",
    ) -> Self:
        sender = cls.__new__(cls)
        sender._setup(
            destination,
            port,
            version,
            token,
            pixel_count,
            source_pixels,
            channel_order,
            mode,
        )
        return sender

    def send(self, frame: Frame) -> None:
        """Send one frame, of ``pixel_count`` pixels.

        The light shows each fragment of a version 3 frame as it arrives, so one
        that fails part of the way through has changed some of its LEDs.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached. The OS reports these on a later send than the one that
        found the receiver gone, and once each: a send after the receiver is back
        succeeds.
        """
        normalized, kind, count = _pixels(
            frame, self._channels, self._pixel_count, "clip"
        )
        if count != self._pixel_count:
            raise ValueError("frame must have the configured number of pixels")
        self._engine.send(normalized, kind)

    def set_token(self, token: bytes) -> None:
        """Use a new login's token from the next frame on, on the same socket.

        Waits for a frame being sent: no frame goes out with two tokens.
        """
        self._engine.set_token(_token(token))

    def close(self) -> None:
        self._engine.close()

    @property
    def closed(self) -> bool:
        return self._engine.closed
