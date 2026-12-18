"""Typed ipaddress destinations: IPv4 sends, IPv6 rules and type errors."""

import socket
from collections.abc import Callable
from ipaddress import IPv4Address, IPv6Address

import pytest

from ledfx_senders import _native

UUID = "12345678-1234-1234-1234-123456789abc"

Constructor = Callable[[object], object]

# The native engines take a socket destination: "address:port" as before, or
# an (IPv4Address | IPv6Address, port) pair.
NATIVE_ENGINES: dict[str, Constructor] = {
    "Engine": lambda destination: _native.Engine(
        [],
        [],
        0,
        [destination],  # type: ignore[arg-type]
        b"",
        [],
    ),
    "PacketEngine": lambda destination: _native.PacketEngine(
        "ddp",
        3,
        destination,  # type: ignore[arg-type]
        1,
        "capture",
    ),
    "StatefulEngine": lambda destination: _native.StatefulEngine(
        "realtime",
        1,
        destination,  # type: ignore[arg-type]
        "DRGB",
        [],
        1,
        True,
        0.5,
        "capture",
    ),
    "ArtNetEngine": lambda destination: _native.ArtNetEngine(
        1,
        destination,  # type: ignore[arg-type]
        0,
        510,
        True,
        1,
        0,
        b"",
        b"",
        "RGB",
        "None",
        False,
        "capture",
    ),
    "NanoleafEngine": lambda destination: _native.NanoleafEngine(
        destination,  # type: ignore[arg-type]
        1,
        (7,),
        "capture",
    ),
}


@pytest.mark.parametrize("name", NATIVE_ENGINES)
def test_native_engine_rejects_ipv6_address(name: str) -> None:
    with pytest.raises(ValueError, match="IPv6 destinations are not supported"):
        NATIVE_ENGINES[name]((IPv6Address("::1"), 4048))


@pytest.mark.parametrize("name", NATIVE_ENGINES)
@pytest.mark.parametrize(
    "destination",
    [2130706433, IPv4Address("127.0.0.1"), (2130706433, 4048), ("127.0.0.1",)],
    ids=["int", "address-without-port", "int-pair", "short-tuple"],
)
def test_native_engine_rejects_a_destination_of_the_wrong_type(
    name: str, destination: object
) -> None:
    with pytest.raises(TypeError, match="destination"):
        NATIVE_ENGINES[name](destination)


def test_native_packet_engine_sends_to_a_typed_address() -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        receiver.settimeout(1)
        port = int(receiver.getsockname()[1])
        engine = _native.PacketEngine("opc", 1, (IPv4Address("127.0.0.1"), port), 0)
        engine.send(b"abc")
        assert receiver.recv(65535) == bytes([0, 0, 0, 3]) + b"abc"
        engine.close()


def test_native_typed_override_must_still_be_loopback() -> None:
    with pytest.raises(ValueError, match="override must be loopback"):
        _native.PacketEngine(
            "ddp",
            3,
            "192.0.2.1:4048",
            1,
            "capture",
            override_destination=(IPv4Address("192.0.2.2"), 4048),
        )


@pytest.mark.parametrize("destination", [2130706433, b"::1", None])
def test_native_hue_engine_rejects_a_destination_of_the_wrong_type(
    destination: object,
) -> None:
    with pytest.raises(TypeError, match="destination"):
        _native.HueEngine(
            destination,  # type: ignore[arg-type]
            2100,
            b"id",
            bytes(16),
            UUID.encode(),
            bytes([7]),
            0,
            1.0,
            1.0,
            1.0,
        )
