"""E1.31 to a broadcast address, which the OS refuses without SO_BROADCAST."""

import pytest
from network_namespace import run_in_network_namespace

from ledfx_senders import E131Sender
from ledfx_senders.e131 import ChannelLayout, E131Destinations


def test_every_receiver_on_the_network_gets_the_frame_and_its_sync() -> None:
    result = run_in_network_namespace(
        """
from ledfx_senders import E131Sender
from ledfx_senders.e131 import ChannelLayout

receivers = []
for _ in range(2):
    receiver = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    receiver.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    receiver.bind(("", 5568))
    receiver.settimeout(2)
    receivers.append(receiver)
sender = E131Sender.broadcast(
    ChannelLayout(3, universe_size=1), "127.255.255.255", source_name="test"
)
sender.send(bytes([1, 2, 3]))
# Discovery still goes to its group, which this host has no route to.
sender.service()
sender.send(bytes([4, 5, 6]))
sizes = [[len(r.recv(2048)) for _ in range(8)] for r in receivers]
sender.close(False)
print(json.dumps({"sizes": sizes, "cleanup": sender._engine.cleanup_error()}))
"""
    )
    # Three universes and their sync, twice.
    assert result == {"sizes": [[638, 638, 638, 49] * 2] * 2, "cleanup": None}


def test_only_a_broadcast_sender_may_broadcast() -> None:
    layout = ChannelLayout(3)
    broadcast = E131Sender.broadcast(layout, "127.255.255.255", source_name="test")
    unicast = E131Sender.unicast(layout, "127.0.0.1", source_name="test")
    multicast = E131Sender.multicast(layout, source_name="test")
    assert broadcast._engine._test_broadcast()
    assert not unicast._engine._test_broadcast()
    assert not multicast._engine._test_broadcast()


def test_data_and_sync_go_to_the_address_and_discovery_to_its_group() -> None:
    sender = E131Sender._test_sender(
        ChannelLayout(2, universe_size=1),
        E131Destinations.broadcast("192.0.2.255", 6000),
        source_name="test",
        mode="capture",
        clock=lambda: 0.0,
    )
    sender.send(bytes(2))
    sender.service()
    assert [destination for _, destination in sender._engine.captures()] == [
        "192.0.2.255:6000",
        "192.0.2.255:6000",
        "192.0.2.255:6000",
        "239.255.250.214:5568",
    ]


def test_a_broadcast_needs_an_address() -> None:
    with pytest.raises(ValueError, match="needs its address"):
        E131Destinations(None, is_broadcast=True)


@pytest.mark.parametrize("destination", ["239.255.0.1", "::1", "led-wall.example"])
def test_broadcast_refuses_what_is_not_an_ipv4_broadcast(destination: str) -> None:
    with pytest.raises(ValueError):
        E131Destinations.broadcast(destination)
