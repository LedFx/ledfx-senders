"""A unicast receiver whose host does not answer, and the ICMP errors that differ.

Linux tells a UDP socket of an unreachable host only with IP_RECVERR, which also
lets in errors that do not mean the receiver is gone. Most of these tests forge
the ICMP errors with a raw socket, which a network namespace allows, so that each
arrives when the test needs it.
"""

import errno

import pytest
from network_namespace import run_in_network_namespace

# One end of a veth pair is the sender's network. The other belongs to a second
# namespace, the LAN, where the receiver's host answers ARP once told to.
_LAN = """
import shutil, subprocess, time
from ledfx_senders import DDPSender, E131Sender, UDPRealtimeSender
from ledfx_senders.e131 import ChannelLayout

HOST = '''
import os, socket, subprocess, sys
os.unshare(os.CLONE_NEWNET)
print("ready", flush=True)
sys.stdin.readline()
subprocess.run("ip addr add 10.9.0.2/24 dev v1; ip link set v1 up", shell=True, check=True)
receiver = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
receiver.bind(("10.9.0.2", 4048))
print("up", flush=True)
receiver.settimeout(20)
receiver.recv(2048)
print("received", flush=True)
sys.stdin.readline()
'''
if not shutil.which("ip"):
    print("needs the ip command", file=sys.stderr)
    sys.exit(77)
host = subprocess.Popen(
    [sys.executable, "-I", "-c", HOST],
    stdin=subprocess.PIPE, stdout=subprocess.PIPE, text=True,
)
host.stdout.readline()
made = subprocess.run(
    f"ip link add v0 type veth peer name v1 netns {host.pid} &&"
    f" nsenter -t {host.pid} -n ip link set v1 up &&"
    " ip addr add 10.9.0.1/24 dev v0 && ip link set v0 up",
    shell=True, capture_output=True, text=True,
)
if made.returncode:
    print(f"no veth pair: {made.stderr}", file=sys.stderr)
    sys.exit(77)
"""

# A DDP sender with a receiver on loopback, and ICMP errors about its datagrams.
_FORGED = """
from ledfx_senders import DDPSender

receiver = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
receiver.bind(("127.0.0.1", 0))
receiver.settimeout(2)
port = receiver.getsockname()[1]

def open_sender(datagrams, backend):
    return DDPSender._test_sender(
        1440 * datagrams, destination="127.0.0.1", port=port, mode="socket",
        backend=backend,
    )

def checksum(data):
    total = sum(struct.unpack(f"!{len(data) // 2}H", data))
    total = (total >> 16) + (total & 0xFFFF)
    return ~(total + (total >> 16)) & 0xFFFF

def icmp(source_port, kind, code):
    # The error quotes the headers of the datagram it is about. 1400 is the
    # next hop's MTU, which only fragmentation needed reads.
    loopback = socket.inet_aton("127.0.0.1")
    quoted = struct.pack(
        "!BBHHHBBH4s4s", 0x45, 0, 1478, 0, 0, 64, 17, 0, loopback, loopback
    ) + struct.pack("!HHHH", source_port, port, 1458, 0)
    body = struct.pack("!HH", 0, 1400) + quoted
    total = checksum(struct.pack("!BBH", kind, code, 0) + body)
    return struct.pack("!BBH", kind, code, total) + body

raw = socket.socket(socket.AF_INET, socket.SOCK_RAW, socket.IPPROTO_ICMP)

def outcome(sender, value):
    try:
        sender.send(bytes([value]) * sender.channel_count)
        return None
    except OSError as error:
        return error.errno

def arrived():
    # Loopback delivers before send returns, so whatever was sent is waiting.
    frames = []
    receiver.setblocking(False)
    while True:
        try:
            packet = receiver.recv(2048)
        except BlockingIOError:
            return frames
        frames.append((int.from_bytes(packet[4:8], "big") // 1440, packet[10]))
"""


def test_an_absent_host_is_reported_until_it_is_back() -> None:
    result = run_in_network_namespace(
        _LAN
        + """
senders = {
    "ddp": DDPSender(30, destination="10.9.0.2"),
    "ddp, seven datagrams": DDPSender(9000, destination="10.9.0.2"),
    "e131": E131Sender.unicast(
        ChannelLayout(1024), "10.9.0.2", source_name="test", port=4048
    ),
    "realtime": UDPRealtimeSender(
        destination="10.9.0.2", port=4048, pixel_count=10, packet_type="DRGB",
        timeout=2, minimise_traffic=False,
    ),
}

def send(name, value):
    sender = senders[name]
    frame = bytes([value]) * (1024 if name == "e131" else sender.channel_count)
    if name == "realtime":
        sender.send(frame, time.monotonic())
    else:
        sender.send(frame)

errors = {name: [] for name in senders}
start = time.monotonic()
while time.monotonic() - start < 8:
    for name in senders:
        try:
            send(name, 1)
        except OSError as error:
            errors[name].append(error.errno)
    time.sleep(0.02)

def tell_host():
    host.stdin.write("\\n")
    host.stdin.flush()

def send_for(seconds):
    seen = []
    start = time.monotonic()
    while time.monotonic() - start < seconds:
        for name in senders:
            try:
                send(name, 2)
            except OSError as error:
                seen.append(error.errno)
        time.sleep(0.02)
    return seen

tell_host()
assert host.stdout.readline() == "up\\n"
# A datagram that gave up on the host before it came back is still reported.
send_for(1)
received = host.stdout.readline()
late = send_for(4)
tell_host()
print(json.dumps({"errors": errors, "received": received, "late": late}))
"""
    )
    errors = result["errors"]
    assert isinstance(errors, dict)
    for name, seen in errors.items():
        # ARP gives up after 3 s, then starts over: one report each time.
        assert seen == [errno.EHOSTUNREACH] * 2, name
    assert result["received"] == "received\n"
    assert result["late"] == []


@pytest.mark.parametrize("backend", ["portable", "batched"])
@pytest.mark.parametrize(
    "kind,code,expected",
    [
        pytest.param(3, 0, errno.ENETUNREACH, id="network-unreachable"),
        pytest.param(3, 1, errno.EHOSTUNREACH, id="host-unreachable"),
        pytest.param(3, 3, errno.ECONNREFUSED, id="port-unreachable"),
        pytest.param(3, 13, errno.EHOSTUNREACH, id="filtered"),
        pytest.param(3, 4, None, id="fragmentation-needed"),
        pytest.param(11, 0, None, id="time-exceeded"),
        pytest.param(11, 1, None, id="reassembly-time-exceeded"),
    ],
)
def test_only_an_unreachable_receiver_fails_a_frame(
    backend: str, kind: int, code: int, expected: int | None
) -> None:
    result = run_in_network_namespace(
        _FORGED
        + f"""
sender = open_sender(3, {backend!r})
sender.send(bytes([1]) * 4320)
source_port = receiver.recvfrom(2048)[1][1]
arrived()
outcomes, frames = [], []
for value in range(2, 8):
    if value in (3, 5):
        # Several errors about one frame are one report.
        for _ in range(3):
            raw.sendto(icmp(source_port, {kind}, {code}), ("127.0.0.1", 0))
    outcomes.append(outcome(sender, value))
    frames.append(arrived())
print(json.dumps({{"outcomes": outcomes, "frames": frames}}))
"""
    )
    assert result["outcomes"] == [None, expected, None, expected, None, None]
    # A frame that failed was not sent at all; every other arrived once, whole.
    assert result["frames"] == [
        []
        if expected is not None and value in (3, 5)
        else [[i, value] for i in range(3)]
        for value in range(2, 8)
    ]


@pytest.mark.parametrize(
    "kind,code,expected",
    [
        pytest.param(3, 1, errno.EHOSTUNREACH, id="host-unreachable"),
        pytest.param(3, 3, errno.ECONNREFUSED, id="port-unreachable"),
        pytest.param(3, 4, None, id="fragmentation-needed"),
        pytest.param(11, 0, None, id="time-exceeded"),
    ],
)
def test_a_sender_that_reads_answers_tells_these_errors_apart_too(
    kind: int, code: int, expected: int | None
) -> None:
    result = run_in_network_namespace(
        _FORGED
        + f"""
from ledfx_senders import LifxSender

sender = LifxSender(
    destination="127.0.0.1", port=port, serial=bytes(6), source=2,
    tile_size=None, pixel_count=1, source_pixels=(0,),
)
sender.send(bytes(3))
source_port = receiver.recvfrom(2048)[1][1]
for _ in range(3):
    raw.sendto(icmp(source_port, {kind}, {code}), ("127.0.0.1", 0))
outcomes = []
for _ in range(4):
    try:
        outcomes.append(sender.send(bytes(3)))
    except OSError as error:
        outcomes.append(error.errno)
print(json.dumps({{"outcomes": outcomes}}))
"""
    )
    # Two frames may wait for the light's answer, which it never gives here. Once
    # it is reported gone, the frames before that count no more.
    assert result["outcomes"] == (
        [True, False, False, False]
        if expected is None
        else [expected, True, True, False]
    )


@pytest.mark.parametrize("backend", ["portable", "batched"])
def test_errors_during_a_batch_never_split_or_repeat_a_frame(backend: str) -> None:
    result = run_in_network_namespace(
        _FORGED
        + f"""
import threading

sender = open_sender(40, {backend!r})
sender.send(bytes(sender.channel_count))
source_port = receiver.recvfrom(2048)[1][1]
arrived()
stop = threading.Event()

def flood():
    errors = [icmp(source_port, 3, 1), icmp(source_port, 11, 0)]
    with socket.socket(socket.AF_INET, socket.SOCK_RAW, socket.IPPROTO_ICMP) as raw:
        while not stop.is_set():
            for error in errors:
                raw.sendto(error, ("127.0.0.1", 0))

thread = threading.Thread(target=flood)
thread.start()
sent = failed = 0
wrong = []
for i in range(1500):
    value = i % 251
    error = outcome(sender, value)
    frame = arrived()
    if error is None:
        sent += 1
        if frame != [(j, value) for j in range(40)]:
            wrong.append([i, error, len(frame)])
    else:
        failed += 1
        if frame or error != {errno.EHOSTUNREACH}:
            wrong.append([i, error, len(frame)])
stop.set()
thread.join()
print(json.dumps({{"sent": sent, "failed": failed, "wrong": wrong[:20]}}))
"""
    )
    assert result["wrong"] == []
    assert result["sent"] and result["failed"], result


def test_a_chatty_receiver_does_not_hide_its_absence() -> None:
    # Nothing reads a receiver's replies, and once they fill the sender's buffer
    # Linux has no room to queue the reason a send failed.
    result = run_in_network_namespace(
        _FORGED
        + """
sender = open_sender(3, "batched")
sender.send(bytes(4320))
address = receiver.recvfrom(2048)[1]
arrived()
for _ in range(2000):
    receiver.sendto(bytes(1000), address)
raw.sendto(icmp(address[1], 3, 1), ("127.0.0.1", 0))
outcomes, frames = [], []
for value in range(3):
    outcomes.append(outcome(sender, value))
    frames.append(len(arrived()))
print(json.dumps({"outcomes": outcomes, "frames": frames}))
"""
    )
    assert result == {
        "outcomes": [errno.EHOSTUNREACH, None, None],
        "frames": [0, 3, 3],
    }


@pytest.mark.parametrize("backend", ["portable", "batched"])
def test_a_full_device_queue_still_drops_silently(backend: str) -> None:
    result = run_in_network_namespace(
        _FORGED
        + f"""
import subprocess

shaped = subprocess.run(
    "tc qdisc add dev lo root tbf rate 8kbit burst 2kb limit 4kb",
    shell=True, capture_output=True, text=True,
)
if shaped.returncode:
    print(f"no tbf queue: {{shaped.stderr}}", file=sys.stderr)
    sys.exit(77)
# The option that reports an absent host also reports this, as ENOBUFS.
plain = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
plain.setsockopt(socket.IPPROTO_IP, 11, 1)
plain.connect(("127.0.0.1", port))
plain_error = None
try:
    for _ in range(10):
        plain.send(bytes(1440))
except OSError as error:
    plain_error = error.errno
sender = open_sender(5, {backend!r})
outcomes = [outcome(sender, value) for value in range(10)]
print(json.dumps({{"plain": plain_error, "outcomes": outcomes}}))
"""
    )
    assert result == {"plain": errno.ENOBUFS, "outcomes": [None] * 10}
