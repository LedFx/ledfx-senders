"""Destinations shared by the UDP senders."""

import socket
from ipaddress import IPv4Address, IPv6Address
from typing import TypeAlias

# What a native UDP engine takes: "address:port", or an address object and
# port that the engine converts itself. Those engines raise ValueError for IPv6.
SocketDestination: TypeAlias = str | tuple[IPv4Address | IPv6Address, int]


def socket_destination(
    destination: str | IPv4Address | IPv6Address, port: int
) -> SocketDestination:
    """Pass a typed address to the engine as it is; resolve anything else as before."""
    if isinstance(destination, (IPv4Address, IPv6Address)):
        return (destination, port)
    return f"{socket.gethostbyname(destination)}:{port}"
