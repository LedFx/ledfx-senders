"""Destinations shared by the UDP senders."""

from ipaddress import IPv4Address, IPv6Address
from typing import TypeAlias

# What a native UDP engine takes: "address:port", or an address object and
# port that the engine converts itself. Those engines raise ValueError for IPv6.
SocketDestination: TypeAlias = str | tuple[IPv4Address | IPv6Address, int]
