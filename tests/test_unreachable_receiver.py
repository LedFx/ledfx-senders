"""A unicast sender's socket is connected, so a receiver that is gone raises from send."""

import errno
import socket
import time
from collections.abc import Callable
from typing import Protocol, TypeAlias

import numpy as np
import pytest
from numpy.typing import NDArray

from ledfx_senders import (
    ArtNetSender,
    DDPSender,
    E131Sender,
    LifxSender,
    NanoleafSender,
    OPCSender,
    OSCSender,
    TwinklySender,
    UDPRealtimeSender,
)
from ledfx_senders.e131 import ChannelLayout


class _Sender(Protocol):
    def close(self) -> None: ...


# A sender, and a function that sends it a frame distinct for each number.
Opened: TypeAlias = tuple[_Sender, Callable[[int], None]]


def _frame(value: int) -> NDArray[np.uint8]:
    return np.full((1, 3), value, dtype=np.uint8)


def _ddp(port: int) -> Opened:
    sender = DDPSender(3, destination="127.0.0.1", port=port)
    return sender, lambda value: sender.send(_frame(value))


def _opc(port: int) -> Opened:
    sender = OPCSender(1, destination="127.0.0.1", port=port)
    return sender, lambda value: sender.send(_frame(value))


def _e131(port: int) -> Opened:
    sender = E131Sender.unicast(
        ChannelLayout(3), "127.0.0.1", source_name="test", port=port
    )
    # Discovery still goes to its group: keep it on loopback.
    sender._engine._test_loopback_multicast()
    return sender, lambda value: sender.send(_frame(value))


def _artnet(port: int) -> Opened:
    sender = ArtNetSender(
        destination="127.0.0.1",
        port=port,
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
    )
    return sender, lambda value: sender.send(_frame(value))


def _osc(port: int) -> Opened:
    sender = OSCSender(
        destination="127.0.0.1",
        port=port,
        pixel_count=1,
        path="/x",
        send_type="One_Argument",
    )
    return sender, lambda value: sender.send(_frame(value), now=time.monotonic())


def _realtime(port: int) -> Opened:
    sender = UDPRealtimeSender(
        destination="127.0.0.1",
        port=port,
        pixel_count=1,
        packet_type="DRGB",
        timeout=1,
        minimise_traffic=False,
    )
    return sender, lambda value: sender.send(_frame(value), now=time.monotonic())


def _nanoleaf(port: int) -> Opened:
    sender = NanoleafSender(
        destination="127.0.0.1", port=port, version=1, panel_ids=(7,)
    )
    return sender, lambda value: sender.send(_frame(value))


def _twinkly(port: int) -> Opened:
    sender = TwinklySender(
        destination="127.0.0.1",
        port=port,
        version=3,
        token=bytes(8),
        pixel_count=1,
        source_pixels=(0,),
        channel_order=(0, 1, 2),
    )
    return sender, lambda value: sender.send(_frame(value))


def _lifx(port: int) -> Opened:
    sender = LifxSender(
        destination="127.0.0.1",
        port=port,
        serial=bytes(6),
        source=2,
        tile_size=None,
        pixel_count=1,
        source_pixels=(0,),
    )

    def send(value: int) -> None:
        sender.send(_frame(value))

    return sender, send


UNICAST: dict[str, Callable[[int], Opened]] = {
    "ddp": _ddp,
    "opc": _opc,
    "e131": _e131,
    "artnet": _artnet,
    "osc": _osc,
    "realtime": _realtime,
    "lifx": _lifx,
    "nanoleaf": _nanoleaf,
    "twinkly": _twinkly,
}


def _receiver(port: int) -> socket.socket:
    receiver = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    receiver.bind(("127.0.0.1", port))
    receiver.settimeout(2)
    return receiver


def _refused(send: Callable[[int], None]) -> ConnectionRefusedError:
    """Send until the OS reports the closed port.

    The ICMP port-unreachable that answers one send is reported by a later one.
    """
    for value in range(2, 202):
        try:
            send(value)
        except ConnectionRefusedError as error:
            return error
        time.sleep(0.01)
    pytest.fail("a closed receiver was never reported")


@pytest.mark.parametrize("name", sorted(UNICAST))
def test_a_closed_receiver_is_refused_until_it_is_bound_again(name: str) -> None:
    receiver = _receiver(0)
    port = int(receiver.getsockname()[1])
    sender, send = UNICAST[name](port)
    try:
        send(1)
        assert receiver.recv(65535)
        receiver.close()

        error = _refused(send)
        assert error.errno == errno.ECONNREFUSED

        # The report does not stick: the next send reaches a receiver bound
        # again on the same port.
        with _receiver(port) as receiver:
            send(255)
            assert receiver.recv(65535)
            sender.close()
    finally:
        sender.close()


def test_an_unchanged_osc_frame_finds_the_receiver_gone() -> None:
    receiver = _receiver(0)
    port = int(receiver.getsockname()[1])
    sender = OSCSender(
        destination="127.0.0.1",
        port=port,
        pixel_count=1,
        path="/x",
        send_type="One_Argument",
        keepalive_interval=0.01,
    )
    try:
        sender.send(_frame(1), now=time.monotonic())
        assert receiver.recv(65535)
        receiver.close()
        error = _refused(lambda _: sender.send(_frame(1), now=time.monotonic()))
        assert error.errno == errno.ECONNREFUSED
    finally:
        sender.close()


def test_multicast_e131_never_raises_without_a_receiver() -> None:
    sender = E131Sender.multicast(ChannelLayout(3), source_name="test")
    sender._engine._test_loopback_multicast()
    for value in range(50):
        sender.send(_frame(value))
        time.sleep(0.005)
    sender.service()
    sender.close(False)
    assert sender._engine.cleanup_error() is None
