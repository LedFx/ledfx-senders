"""Typed ipaddress destinations: IPv4 sends, IPv6 rules and type errors."""

import socket
from collections.abc import Callable
from ipaddress import IPv4Address, IPv6Address

import pytest

from ledfx_senders import (
    ArtNetSender,
    DDPSender,
    E131Sender,
    HueSender,
    LifxSender,
    NanoleafSender,
    OPCSender,
    OSCSender,
    TwinklySender,
    UDPRealtimeSender,
    _native,
)
from ledfx_senders.e131 import ChannelLayout, E131Destinations

UUID = "12345678-1234-1234-1234-123456789abc"

Constructor = Callable[[object], object]

# One public constructor per UDP sender, each taking only the destination.
UDP_SENDERS: dict[str, Constructor] = {
    "ddp": lambda destination: DDPSender(3, destination=destination),  # type: ignore[arg-type]
    "opc": lambda destination: OPCSender(1, destination=destination),  # type: ignore[arg-type]
    "e131": lambda destination: E131Sender.unicast(
        ChannelLayout(3),
        destination,  # type: ignore[arg-type]
        source_name="typed",
    ),
    "artnet": lambda destination: ArtNetSender(
        destination=destination,  # type: ignore[arg-type]
        port=6454,
        universe=0,
        packet_size=510,
        even_packet_size=True,
        dmx_start_address=1,
        pixel_count=1,
        pixels_per_device=0,
        pre_amble=b"",
        post_amble=b"",
        rgb_order="RGB",
        white_mode="None",
        broadcast=False,
    ),
    "osc": lambda destination: OSCSender(
        destination=destination,  # type: ignore[arg-type]
        pixel_count=1,
        path="/x",
        send_type="One_Argument",
    ),
    "realtime": lambda destination: UDPRealtimeSender(
        destination=destination,  # type: ignore[arg-type]
        pixel_count=1,
        packet_type="DRGB",
        timeout=1,
        minimise_traffic=True,
    ),
    "nanoleaf": lambda destination: NanoleafSender(
        destination=destination,  # type: ignore[arg-type]
        port=60222,
        version=1,
        panel_ids=(7,),
    ),
    "lifx": lambda destination: LifxSender(
        destination=destination,  # type: ignore[arg-type]
        serial=bytes(6),
        source=2,
        tile_size=None,
        pixel_count=1,
        source_pixels=(0,),
    ),
    "twinkly": lambda destination: TwinklySender(
        destination=destination,  # type: ignore[arg-type]
        version=3,
        token=bytes(8),
        pixel_count=1,
        source_pixels=(0,),
        channel_order=(0, 1, 2),
    ),
}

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
    "LifxEngine": lambda destination: _native.LifxEngine(
        destination,  # type: ignore[arg-type]
        bytes(6),
        2,
        None,
        1,
        (0,),
        "capture",
    ),
    "TwinklyEngine": lambda destination: _native.TwinklyEngine(
        destination,  # type: ignore[arg-type]
        3,
        bytes(8),
        1,
        (0,),
        (0, 1, 2),
        "capture",
    ),
}


def hue(destination: object, port: int = 2100, timeout: float = 5.0) -> HueSender:
    return HueSender(
        destination=destination,  # type: ignore[arg-type]
        port=port,
        psk_identity=b"hue-fixture",
        client_key=bytes(range(16)),
        entertainment_id=UUID,
        channel_ids=(7,),
        connect_timeout=timeout,
    )


def ipv6_loopback() -> None:
    try:
        with socket.socket(socket.AF_INET6, socket.SOCK_DGRAM) as capability:
            capability.bind(("::1", 0))
    except OSError as exc:
        pytest.skip(f"IPv6 loopback unavailable: {exc}")


@pytest.mark.parametrize("name", UDP_SENDERS)
def test_udp_sender_rejects_ipv6_address_at_construction(name: str) -> None:
    with pytest.raises(ValueError, match="IPv6 destinations are not supported"):
        UDP_SENDERS[name](IPv6Address("::1"))


@pytest.mark.parametrize("name", UDP_SENDERS)
@pytest.mark.parametrize("destination", [2130706433, None])
def test_udp_sender_rejects_a_destination_of_the_wrong_type(
    name: str, destination: object
) -> None:
    with pytest.raises(TypeError):
        UDP_SENDERS[name](destination)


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


def test_e131_unicast_to_a_typed_address() -> None:
    sender = E131Sender._test_sender(
        ChannelLayout(3),
        E131Destinations.unicast(IPv4Address("127.0.0.1")),
        source_name="typed",
        mode="capture",
        clock=lambda: 0.0,
    )
    sender.send(bytes(3))
    assert [d for _, d in sender._engine.captures()] == [
        "127.0.0.1:5568",
        "127.0.0.1:5568",
    ]
    sender.close(False)


@pytest.mark.parametrize("backend", ["portable", "batched"])
def test_e131_typed_override_sends_over_loopback(backend: str) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        receiver.settimeout(2)
        sender = E131Sender._test_sender(
            ChannelLayout(3),
            E131Destinations.unicast(IPv4Address("192.0.2.1")),
            source_name="typed",
            mode="socket",
            backend=backend,
            override_destination=(
                IPv4Address("127.0.0.1"),
                int(receiver.getsockname()[1]),
            ),
            clock=lambda: 0.0,
        )
        sender.send(bytes([1, 2, 3]))
        packets = [receiver.recv(2048) for _ in range(2)]
        assert [len(p) for p in packets] == [638, 49]
        assert packets[0][126:129] == bytes([1, 2, 3])
        sender.close(False)


@pytest.mark.parametrize("protocol", ["osc", "realtime"])
@pytest.mark.parametrize("destination", ["127.0.0.1", IPv4Address("127.0.0.1")])
def test_stateful_sender_sends_to_its_destination(
    protocol: str, destination: str | IPv4Address
) -> None:
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as receiver:
        receiver.bind(("127.0.0.1", 0))
        receiver.settimeout(1)
        port = int(receiver.getsockname()[1])
        sender = (
            OSCSender(
                destination=destination,
                port=port,
                pixel_count=1,
                path="/x",
                send_type="One_Argument",
            )
            if protocol == "osc"
            else UDPRealtimeSender(
                destination=destination,
                port=port,
                pixel_count=1,
                packet_type="DRGB",
                timeout=1,
                minimise_traffic=True,
            )
        )
        sender.send(bytes([1, 2, 3]), now=0)
        packet = receiver.recv(65535)
        assert (
            packet.startswith(b"/x\0")
            if protocol == "osc"
            else packet == bytes([2, 1, 1, 2, 3])
        )
        sender.close()


@pytest.mark.parametrize(
    "destination",
    ["127.0.0.1", IPv4Address("127.0.0.1"), "::1", IPv6Address("::1")],
    ids=["str-v4", "IPv4Address", "str-v6", "IPv6Address"],
)
def test_hue_connect_sends_its_handshake_to_the_destination(
    destination: str | IPv4Address | IPv6Address,
) -> None:
    family = socket.AF_INET if "." in str(destination) else socket.AF_INET6
    if family == socket.AF_INET6:
        ipv6_loopback()
    with socket.socket(family, socket.SOCK_DGRAM) as peer:
        peer.bind((str(destination), 0))
        peer.settimeout(2)
        sender = hue(destination, port=int(peer.getsockname()[1]), timeout=0.2)
        try:
            with pytest.raises(TimeoutError):
                sender.connect()
            record = peer.recv(65535)
            # A DTLS 1.2 handshake record carrying the ClientHello.
            assert record[0] == 22 and record[1:3] == b"\xfe\xfd"
        finally:
            sender.close()


@pytest.mark.parametrize("destination", [2130706433, b"127.0.0.1", None])
def test_hue_rejects_a_destination_of_the_wrong_type(destination: object) -> None:
    with pytest.raises(TypeError, match="destination"):
        hue(destination)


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
