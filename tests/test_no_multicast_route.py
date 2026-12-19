"""E1.31 on a host with no route to the multicast groups.

An isolated LED network, with a static address and no default gateway, has no
route to 239.255.0.0/16: a send to a group fails with ENETUNREACH. Each test runs
its sender in a child process inside its own network namespace, whose only
interface is loopback, to make such a host.
"""

import errno
import json
import os
import subprocess
import sys

import pytest

# Bring loopback up in a new user and network namespace, then run the scenario
# and print its result as JSON. Exit 77 when the namespace cannot be made, as in
# a container, or where unprivileged user namespaces get no capabilities.
_PRELUDE = """
import fcntl, json, os, socket, struct, sys
SIOCGIFFLAGS, SIOCSIFFLAGS, IFF_UP = 0x8913, 0x8914, 0x1
try:
    os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNET)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as control:
        request = struct.pack("16sH14x", b"lo", 0)
        flags = struct.unpack("16sH14x", fcntl.ioctl(control, SIOCGIFFLAGS, request))[1]
        fcntl.ioctl(control, SIOCSIFFLAGS, struct.pack("16sH14x", b"lo", flags | IFF_UP))
except OSError:
    sys.exit(77)
from ledfx_senders import E131Sender
from ledfx_senders.e131 import ChannelLayout
"""


def _without_multicast_route(scenario: str) -> dict[str, object]:
    if not hasattr(os, "unshare"):
        pytest.skip("os.unshare needs Linux and Python 3.12")
    child = subprocess.run(
        [sys.executable, "-I", "-c", _PRELUDE + scenario],
        capture_output=True,
        text=True,
        timeout=60,
        check=False,
    )
    if child.returncode == 77:
        pytest.skip("this host cannot make an unprivileged network namespace")
    assert child.returncode == 0, child.stderr
    result: dict[str, object] = json.loads(child.stdout)
    return result


def test_the_namespace_has_no_route_to_the_groups() -> None:
    result = _without_multicast_route(
        """
with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as sender:
    try:
        sender.sendto(b"x", ("239.255.249.255", 5568))
        print(json.dumps({"errno": None}))
    except OSError as error:
        print(json.dumps({"errno": error.errno}))
"""
    )
    assert result == {"errno": errno.ENETUNREACH}


def test_unicast_sends_frames_and_sync_to_its_receiver() -> None:
    result = _without_multicast_route(
        """
receiver = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
receiver.bind(("127.0.0.1", 0))
receiver.settimeout(2)
port = receiver.getsockname()[1]
sender = E131Sender.unicast(
    ChannelLayout(3, universe_size=1), "127.0.0.1", source_name="test", port=port
)
sizes = []
for value in range(5):
    sender.send(bytes([value] * 3))
    sizes.append([len(receiver.recv(2048)) for _ in range(4)])
# Discovery is due on the first service, and its group cannot be reached.
sender.service()
sender.send(bytes([9, 9, 9]))
sizes.append([len(receiver.recv(2048)) for _ in range(4)])
sender.close(False)
print(json.dumps({"sizes": sizes, "cleanup": sender._engine.cleanup_error()}))
"""
    )
    # Three universes, then their sync, all to the receiver, every frame.
    assert result == {"sizes": [[638, 638, 638, 49]] * 6, "cleanup": None}


def test_multicast_data_that_cannot_go_out_raises() -> None:
    result = _without_multicast_route(
        """
sender = E131Sender.multicast(ChannelLayout(3), source_name="test")
try:
    sender.send(bytes(3))
    print(json.dumps({"errno": None}))
except OSError as error:
    print(json.dumps({"errno": error.errno}))
sender.close(False)
"""
    )
    assert result == {"errno": errno.ENETUNREACH}
