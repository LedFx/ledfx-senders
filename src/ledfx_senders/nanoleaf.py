"""Owned Nanoleaf UDP session, with immutable panel layout."""

from ipaddress import IPv4Address, IPv6Address
from typing import Self

from ledfx_senders import _native
from ledfx_senders._destination import socket_destination
from ledfx_senders._validation import _integer
from ledfx_senders.encoders import _nanoleaf_frame, _nanoleaf_layout
from ledfx_senders.frames import Frame


class NanoleafSender:
    """Finite RGB levels clamp then truncate; one complete UDP datagram.

    V1 supports 255 panels, v2 8188 (IPv4 UDP payload ceiling). The manufacturer's
    <=10 Hz recommendation is distinct from sender CPU throughput. No automatic
    pacing, discovery, REST activation or HTTP animation is performed here.
    """

    def __init__(
        self,
        *,
        destination: str | IPv4Address | IPv6Address,
        port: int,
        version: int,
        panel_ids: tuple[int, ...],
    ) -> None:
        self._setup(destination, port, version, panel_ids, "socket")

    def _setup(
        self,
        destination: str | IPv4Address | IPv6Address,
        port: int,
        version: int,
        panel_ids: tuple[int, ...],
        mode: str,
    ) -> None:
        _integer(version, "version", 1, 2)
        _integer(port, "port", 1, 65535)
        _nanoleaf_layout(version, panel_ids)
        self._count = len(panel_ids)
        self._engine = _native.NanoleafEngine(
            socket_destination(destination, port), version, panel_ids, mode
        )

    @classmethod
    def _test_sender(
        cls,
        *,
        destination: str | IPv4Address | IPv6Address,
        port: int,
        version: int,
        panel_ids: tuple[int, ...],
        mode: str,
    ) -> Self:
        sender = cls.__new__(cls)
        sender._setup(destination, port, version, panel_ids, mode)
        return sender

    def send(self, frame: Frame) -> None:
        normalized, _, _ = _nanoleaf_frame(frame, self._count)
        self._engine.send(normalized)

    def close(self) -> None:
        self._engine.close()

    @property
    def closed(self) -> bool:
        return self._engine.closed
