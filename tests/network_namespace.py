"""Run a scenario in a child process inside its own network namespace."""

import json
import os
import subprocess
import sys

import pytest

# Bring loopback up in a new user and network namespace, then run the scenario
# and print its result as JSON. Exit 77 when the namespace, or something the
# scenario needs in it, cannot be made: in a container, or where unprivileged
# user namespaces get no capabilities.
_PRELUDE = """
import fcntl, json, os, socket, struct, sys
SIOCGIFFLAGS, SIOCSIFFLAGS, IFF_UP = 0x8913, 0x8914, 0x1
try:
    uid, gid = os.getuid(), os.getgid()
    os.unshare(os.CLONE_NEWUSER | os.CLONE_NEWNET)
    # Be root in it, so that the commands a scenario runs keep its capabilities.
    for name, value in [
        ("uid_map", f"0 {uid} 1"), ("setgroups", "deny"), ("gid_map", f"0 {gid} 1")
    ]:
        with open(f"/proc/self/{name}", "w") as file:
            file.write(value)
    with socket.socket(socket.AF_INET, socket.SOCK_DGRAM) as control:
        request = struct.pack("16sH14x", b"lo", 0)
        flags = struct.unpack("16sH14x", fcntl.ioctl(control, SIOCGIFFLAGS, request))[1]
        fcntl.ioctl(control, SIOCSIFFLAGS, struct.pack("16sH14x", b"lo", flags | IFF_UP))
except OSError as error:
    print(f"no unprivileged network namespace: {error}", file=sys.stderr)
    sys.exit(77)
"""


def run_in_network_namespace(scenario: str) -> dict[str, object]:
    """Return the JSON object the scenario prints; skip where it cannot run."""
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
        pytest.skip(child.stderr.strip())
    assert child.returncode == 0, child.stderr
    result: dict[str, object] = json.loads(child.stdout)
    return result
