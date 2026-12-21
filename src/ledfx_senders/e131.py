"""Synchronous E1.31 sender backed by owned native packet storage."""

import logging
import socket
import time
from collections.abc import Callable
from dataclasses import dataclass
from ipaddress import IPv4Address, IPv6Address, ip_address
from typing import Self, TypeAlias
from uuid import UUID, uuid4

from ledfx_senders import _native as _e131
from ledfx_senders import e131_packet
from ledfx_senders._destination import SocketDestination
from ledfx_senders._validation import _integer
from ledfx_senders.e131_buffer import ChannelLayout, normalize_frame
from ledfx_senders.e131_packet import DEFAULT_PORT
from ledfx_senders.frames import Frame

__all__ = ["ChannelLayout", "E131Destinations", "E131Sender"]

_LOGGER = logging.getLogger(__name__)


@dataclass(frozen=True)
class E131Destinations:
    """Where an E131Sender sends its universes.

    Build one with unicast(), for one receiver, broadcast(), for every host of a
    network, or multicast(), for each universe's own group. receiver is None for
    multicast, and is_broadcast says that receiver is a broadcast address.
    """

    receiver: tuple[IPv4Address | IPv6Address, int] | None
    is_broadcast: bool = False

    def __post_init__(self) -> None:
        if self.receiver is None:
            if self.is_broadcast:
                raise ValueError("a broadcast needs its address")
            return
        address, port = self.receiver
        _integer(port, "port", 1, 65535)
        if address.is_multicast:
            raise ValueError(
                f"{address} is a multicast group: use E131Sender.multicast()"
            )
        if address.version == 6:
            raise ValueError(
                "IPv6 destinations are not supported: the UDP transport sends"
                " over IPv4 only"
            )

    @classmethod
    def unicast(
        cls, destination: str | IPv4Address | IPv6Address, port: int = DEFAULT_PORT
    ) -> Self:
        """Every universe to one receiver; a string is looked up as a host name."""
        if destination == "multicast":
            raise ValueError('"multicast" is not a host: use E131Sender.multicast()')
        address = (
            destination
            if isinstance(destination, (IPv4Address, IPv6Address))
            else ip_address(socket.gethostbyname(destination))
        )
        return cls((address, port))

    @classmethod
    def broadcast(
        cls, destination: str | IPv4Address, port: int = DEFAULT_PORT
    ) -> Self:
        """Every universe to a broadcast address, such as 192.0.2.255."""
        return cls((IPv4Address(destination), port), is_broadcast=True)

    @classmethod
    def multicast(cls) -> Self:
        """Each universe to its own group, 239.255.<high byte>.<low byte>."""
        return cls(None)

    def for_universes(self, universes: tuple[int, ...]) -> list[SocketDestination]:
        """The socket address each universe's data packets go to, in order."""
        if self.receiver is None:
            return [(e131_packet.multicast_address(u), DEFAULT_PORT) for u in universes]
        return [self.receiver] * len(universes)


# Templates, spans, channel count, destinations, sync and discovery packets.
_EngineArguments: TypeAlias = tuple[
    list[bytes],
    tuple[tuple[int, int, int, int], ...],
    int,
    list[SocketDestination],
    bytes,
    list[bytes],
]


def _engine_arguments(
    layout: ChannelLayout,
    destinations: E131Destinations,
    source_name: str,
    priority: int,
    cid: UUID | None,
    sync_universe: int,
) -> _EngineArguments:
    cid_bytes = (cid or uuid4()).bytes
    templates = [
        bytes(
            e131_packet.data_template(
                u,
                cid=cid_bytes,
                source_name=source_name,
                priority=priority,
                sync_universe=sync_universe,
            )
        )
        for u in layout.universes
    ]
    return (
        templates,
        layout.spans,
        layout.channel_count,
        destinations.for_universes(layout.universes),
        bytes(e131_packet.sync_template(cid=cid_bytes, sync_universe=sync_universe)),
        list(
            e131_packet.discovery_packets(
                layout.universes, cid=cid_bytes, source_name=source_name
            )
        ),
    )


def _socket_engine(arguments: _EngineArguments, broadcast: bool) -> _e131.Engine:
    return _e131.Engine(*arguments, broadcast=broadcast)


class E131Sender:
    """E1.31 output to one receiver, a broadcast address, or multicast groups.

    E131Sender.unicast(), E131Sender.broadcast() and E131Sender.multicast()
    build the destinations and the sender together.
    """

    def __init__(
        self,
        layout: ChannelLayout,
        destinations: E131Destinations,
        *,
        source_name: str,
        priority: int = 100,
        cid: UUID | None = None,
        sync_universe: int = 63999,
        clock: Callable[[], float] = time.monotonic,
        _open_engine: Callable[[_EngineArguments, bool], _e131.Engine] = _socket_engine,
    ) -> None:
        if not isinstance(destinations, E131Destinations):
            raise TypeError(
                "destinations must be E131Destinations: use E131Sender.unicast()"
                " or E131Sender.multicast()"
            )
        self.layout = layout
        self._clock = clock
        self._engine = _open_engine(
            _engine_arguments(
                layout, destinations, source_name, priority, cid, sync_universe
            ),
            destinations.is_broadcast,
        )

    @classmethod
    def unicast(
        cls,
        layout: ChannelLayout,
        destination: str | IPv4Address | IPv6Address,
        *,
        source_name: str,
        port: int = DEFAULT_PORT,
        priority: int = 100,
        cid: UUID | None = None,
        sync_universe: int = 63999,
        clock: Callable[[], float] = time.monotonic,
    ) -> Self:
        """Send every universe to one receiver. See E131Destinations.unicast()."""
        return cls(
            layout,
            E131Destinations.unicast(destination, port),
            source_name=source_name,
            priority=priority,
            cid=cid,
            sync_universe=sync_universe,
            clock=clock,
        )

    @classmethod
    def broadcast(
        cls,
        layout: ChannelLayout,
        destination: str | IPv4Address,
        *,
        source_name: str,
        port: int = DEFAULT_PORT,
        priority: int = 100,
        cid: UUID | None = None,
        sync_universe: int = 63999,
        clock: Callable[[], float] = time.monotonic,
    ) -> Self:
        """Send every universe to a broadcast address, such as 192.0.2.255."""
        return cls(
            layout,
            E131Destinations.broadcast(destination, port),
            source_name=source_name,
            priority=priority,
            cid=cid,
            sync_universe=sync_universe,
            clock=clock,
        )

    @classmethod
    def multicast(
        cls,
        layout: ChannelLayout,
        *,
        source_name: str,
        priority: int = 100,
        cid: UUID | None = None,
        sync_universe: int = 63999,
        clock: Callable[[], float] = time.monotonic,
    ) -> Self:
        """Send each universe to its own group, 239.255.<high byte>.<low byte>."""
        return cls(
            layout,
            E131Destinations.multicast(),
            source_name=source_name,
            priority=priority,
            cid=cid,
            sync_universe=sync_universe,
            clock=clock,
        )

    @classmethod
    def _test_sender(
        cls,
        layout: ChannelLayout,
        destinations: E131Destinations,
        *,
        source_name: str,
        mode: str,
        backend: str = "batched",
        batch_size: int = 64,
        override_destination: SocketDestination | None = None,
        priority: int = 100,
        cid: UUID | None = None,
        sync_universe: int = 63999,
        clock: Callable[[], float] = time.monotonic,
    ) -> Self:
        def open_test_engine(
            arguments: _EngineArguments, broadcast: bool
        ) -> _e131.Engine:
            return _e131.Engine._test_engine(
                *arguments,
                mode,
                backend,
                batch_size,
                override_destination,
                broadcast,
            )

        return cls(
            layout,
            destinations,
            source_name=source_name,
            priority=priority,
            cid=cid,
            sync_universe=sync_universe,
            clock=clock,
            _open_engine=open_test_engine,
        )

    def send(self, frame: Frame) -> None:
        """Send one frame, then a sync packet.

        A unicast sender sends the sync to its receiver, a broadcast sender to
        its broadcast address, and a multicast sender to the sync universe's
        group.

        Raises ConnectionRefusedError when the receiver's port is closed, and
        OSError with errno EHOSTUNREACH or ENETUNREACH when its host or network
        cannot be reached. The OS reports these on a later send than the one that
        found the receiver gone, and once each: a send after the receiver is back
        succeeds. A broadcast or multicast sender does not notice a receiver that
        is gone. It raises OSError when its own host cannot send the data, except
        that a multicast sync that cannot go out is skipped.
        """
        now = self._clock()
        self._engine.send(normalize_frame(frame, self.layout.channel_count), now)

    def service(self, now: float | None = None) -> None:
        """Send discovery, and refresh the last frame when it is due.

        Raises the errors send() raises for the refresh. Discovery, which goes
        to its multicast group whatever the destination, never raises: one
        that cannot go out, as from a host with no multicast route, is skipped
        until the next is due.
        """
        self._engine.service(self._clock() if now is None else now)

    def close(self, blackout: bool = True) -> None:
        self._engine.close(blackout, self._clock())
        if error := self._engine.cleanup_error():
            _LOGGER.warning("E1.31 cleanup failed: %s", error)

    @property
    def closed(self) -> bool:
        return self._engine.closed
