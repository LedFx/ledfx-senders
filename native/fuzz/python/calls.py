"""Random calls of the library from Python: every sender and encoder, with every kind of frame.

One input of the fuzzer is one run(). A frame that is valid in some form has to give the
same packets as its plain bytes give a second sender, and for the simple protocols those of
a model here. Any other frame has to raise an ordinary exception. A Rust panic comes as a
BaseException, which nothing here catches.

The extension is built into the program that runs this: see embed.rs.
"""

import array
import ctypes
import mmap
import random
import socket
import sys
import threading
import time
from collections import deque
from collections.abc import Callable
from dataclasses import dataclass, field
from functools import partial
from typing import Protocol, TypeVar, cast
from uuid import UUID

import numpy as np

from led_protocols import (
    ArtNetLayout,
    ArtNetSender,
    ColorOrder,
    DDPSender,
    DmxUsbProEncoder,
    DmxUsbProLayout,
    E131Layout,
    E131Sender,
    HueSender,
    LedProfile,
    LifxSender,
    NanoleafSender,
    OPCSender,
    OSCArguments,
    OSCSender,
    PacketType,
    Part,
    SharedArtNetSender,
    SharedE131Sender,
    TwinklySender,
    UDPRealtimeSender,
    WhiteMode,
    WizSender,
    YeelightMethod,
    YeelightSender,
    _native,
    encoders,
)
from led_protocols._sender import Wire, _on_wire, _Output, _wire
from led_protocols.frames import Frame

# What a wrong frame or a closed sender may raise.
ORDINARY = (ValueError, TypeError, OSError, RuntimeError, OverflowError, BufferError)
ORDERS: tuple[ColorOrder, ...] = ("RGB", "RBG", "GRB", "GBR", "BRG", "BGR")
WHITES: tuple[WhiteMode | None, ...] = (None, "zero", "brighter", "accurate", "given")
HOST = "127.0.0.1"


class Source:
    """The fuzzer's bytes as numbers. Zeros once they are used up."""

    def __init__(self, data: bytes, at: int = 0) -> None:
        self.data = data
        self.at = at

    def byte(self) -> int:
        self.at += 1
        return self.data[self.at - 1] if self.at <= len(self.data) else 0

    def below(self, limit: int) -> int:
        number = self.byte()
        if limit > 256:
            number = number << 8 | self.byte()
        return number % limit

    def take(self, count: int) -> bytes:
        """So many bytes: the next ones again and again."""
        some = self.data[self.at : self.at + min(count, 48)] or b"\x00"
        self.at += len(some)
        return (some * (count // len(some) + 1))[:count]


class Clock:
    """The time by which a sender goes, in seconds."""

    now = 0.0

    def __call__(self) -> float:
        return self.now


@dataclass
class Light:
    """A sender or encoder of any protocol."""

    pixels: int
    send: Callable[[Frame], object]
    packets: Callable[[], list[bytes]]
    # With or without a dark picture.
    close: Callable[[bool], object]
    # The packets for these levels, if they are simple to say.
    model: Callable[[bytes], list[bytes]] | None = None
    # Whether only whole levels give the same as bytes.
    whole_levels: bool = False
    # How many levels a frame has for each LED.
    each: int = 3
    # The sender, if there is one.
    output: _Output | None = None
    clock: Clock = field(default_factory=Clock)
    # The extension without the checks in Python, which takes any numeric kind and count.
    native: Callable[[object, int, int], object] | None = None


S = TypeVar("S", bound=_Output)
T = TypeVar("T")


def captured(clock: Clock, make: Callable[[], S]) -> S:
    """A sender that keeps its packets instead of sending them, if it isn't made within
    discarding()."""
    mode = _wire.get().mode
    with _on_wire(Wire(mode="capture" if mode == "socket" else mode, clock=clock)):
        return make()


def discarding(make: Callable[[], T]) -> T:
    """What is made here sends nothing and keeps nothing."""
    with _on_wire(Wire(mode="discard")):
        return make()


class Engine(Protocol):
    def captures(self) -> list[tuple[bytes, str]]: ...
    def send(self, frame: object) -> object: ...


class Captures(Protocol):
    @property
    def _engine(self) -> Engine: ...


def light_of(
    sender: _Output,
    send: Callable[[Frame], object],
    clock: Clock,
    pixels: int,
    *,
    each: int = 3,
    whole_levels: bool = False,
    model: Callable[[bytes], list[bytes]] | None = None,
    changing: int | None = None,
    native: Callable[[object], object] | None = None,
) -> Light:
    """A light of a captured() sender. The byte at `changing` in each packet is its number,
    and comes as 0."""
    engine = cast(Captures, sender)._engine
    straight = native or engine.send

    def packets() -> list[bytes]:
        sent = [packet for packet, _ in engine.captures()]
        if changing is None:
            return sent
        return [p[:changing] + b"\0" + p[changing + 1 :] for p in sent]

    return Light(
        pixels,
        send,
        packets,
        lambda blackout: sender.close(blackout=blackout),
        model,
        whole_levels,
        each,
        sender,
        clock,
        lambda frame, kind, count: straight(frame),
    )


def colored(levels: bytes, order: str, white: WhiteMode | None) -> bytes:
    out = bytearray()
    each = 4 if white == "given" else 3
    for at in range(0, len(levels), each):
        led = levels[at : at + each]
        least = min(led[:3])
        less = least if white == "accurate" else 0
        out += bytes(led["RGB".index(color)] - less for color in order)
        if white == "given":
            out.append(led[3])
        elif white:
            out.append(0 if white == "zero" else least)
    return bytes(out)


def count_of(s: Source, most: int) -> int:
    """Mostly few LEDs, where the edges of kernels and packets are."""
    return 1 + (s.below(40) if s.byte() % 4 else s.below(most)) % most


def colors(s: Source) -> tuple[ColorOrder, WhiteMode | None, int]:
    """Also how many levels a frame then has for each LED."""
    order, white = ORDERS[s.below(6)], WHITES[s.below(5)]
    return order, white, 4 if white == "given" else 3


def ddp(s: Source) -> Light:
    pixels, (order, white, each), clock = count_of(s, 2000), colors(s), Clock()
    sender = captured(
        clock, lambda: DDPSender(HOST, pixels, color_order=order, white_mode=white)
    )

    def model(levels: bytes) -> list[bytes]:
        data = colored(levels, order, white)
        kind = 0x1B if white else 0x0B
        packets = []
        for at in range(0, len(data), 1440):
            part = data[at : at + 1440]
            last = at + 1440 >= len(data)
            head = bytes([0x41 if last else 0x40, 0, kind, 1])
            packets.append(
                head + at.to_bytes(4, "big") + len(part).to_bytes(2, "big") + part
            )
        return packets

    return light_of(
        sender, sender.send, clock, pixels, each=each, model=model, changing=1
    )


def opc(s: Source) -> Light:
    pixels, clock = count_of(s, 21834), Clock()
    sender = captured(clock, lambda: OPCSender(HOST, pixels, channel=7))

    def model(levels: bytes) -> list[bytes]:
        return [b"\x07\0" + len(levels).to_bytes(2, "big") + levels]

    return light_of(sender, sender.send, clock, pixels, model=model)


def realtime(s: Source) -> Light:
    kinds: tuple[PacketType, ...] = (
        "DRGB",
        "WARLS",
        "DRGBW",
        "DNRGB",
        "adaptive_smallest",
        "RGB (HyperHDR)",
    )
    kind, clock = kinds[s.below(6)], Clock()
    # Beyond the limit of a kind the sender takes another one.
    pixels = count_of(s, 500 if kind == "RGB (HyperHDR)" else 2000)
    order, white, each = colors(s)
    skip = bool(s.byte() & 1)
    sender = captured(
        clock,
        lambda: UDPRealtimeSender(
            HOST,
            pixels,
            packet_type=kind,
            timeout=3,
            skip_unchanged=skip,
            color_order=order,
            white_mode=white,
        ),
    )

    def model(levels: bytes) -> list[bytes]:
        return [b"\x02\x03" + colored(levels, order, None)]

    return light_of(
        sender,
        sender.send,
        clock,
        pixels,
        each=each,
        model=model if kind == "DRGB" and not skip and pixels <= 490 else None,
        # A change too small for the bytes is one too.
        whole_levels=skip or kind in ("WARLS", "adaptive_smallest"),
    )


def osc(s: Source) -> Light:
    kinds: tuple[OSCArguments, ...] = ("one", "three", "three_addresses", "all")
    kind, pixels, clock = kinds[s.below(4)], count_of(s, 300), Clock()
    interval = (None, 0.0, 1.0)[s.below(3)]
    sender = captured(
        clock,
        lambda: OSCSender(HOST, pixels, arguments=kind, keepalive_interval=interval),
    )
    return light_of(sender, sender.send, clock, pixels, whole_levels=True)


@dataclass
class Placed:
    """Where a light is in its universes."""

    start: int
    size: int
    group: int
    before: bytes
    after: bytes


def placed(s: Source) -> Placed:
    return Placed(
        1 + s.below(512),
        1 + s.below(512),
        s.below(20),
        s.take(s.below(4)),
        s.take(s.below(4)),
    )


def artnet_layout(s: Source) -> tuple[ArtNetLayout, Placed]:
    pixels, (order, white, _), place = count_of(s, 1500), colors(s), placed(s)
    layout = ArtNetLayout(
        pixels,
        universe=1,
        start_channel=place.start,
        universe_size=place.size,
        pixels_per_device=place.group,
        pre_amble=place.before,
        post_amble=place.after,
        color_order=order,
        white_mode=white,
    )
    return layout, place


def artnet(s: Source) -> Light:
    layout, place = artnet_layout(s)
    pixels, order, white = layout.pixel_count, layout.color_order, layout.white_mode
    clock = Clock()
    sender = captured(
        clock,
        lambda: ArtNetSender(
            HOST,
            pixels,
            universe=1,
            start_channel=place.start,
            universe_size=place.size,
            pixels_per_device=place.group,
            pre_amble=place.before,
            post_amble=place.after,
            color_order=order,
            white_mode=white,
        ),
    )

    def model(levels: bytes) -> list[bytes]:
        data, width, size = colored(levels, order, white), 4 if white else 3, place.size
        each = (place.group if 0 < place.group <= pixels else pixels) * width
        channels = bytearray(place.start - 1)
        for at in range(0, len(data) // each * each, each):
            channels += place.before + data[at : at + each] + place.after
        packets = []
        for number, at in enumerate(range(0, len(channels), size)):
            wire = max(size + size % 2, 2)
            part = bytes(channels[at : at + size]).ljust(wire, b"\0")
            head = b"Art-Net\0\x00\x50\x00\x0e\0\0" + (1 + number).to_bytes(2, "little")
            packets.append(head + wire.to_bytes(2, "big") + part)
        return packets

    return light_of(
        sender,
        sender.send,
        clock,
        pixels,
        each=layout._levels_each,
        model=model,
        # White comes out of the floats before they become bytes.
        whole_levels=white == "accurate",
        changing=12,
        native=sender._part.send,
    )


def shared_artnet(s: Source) -> Light:
    """A light beside a raw universe, or the other way round."""
    layout, _ = artnet_layout(s)
    clock, sync = Clock(), bool(s.byte() & 1)
    sender = captured(clock, lambda: SharedArtNetSender(HOST, sync=sync))
    size = count_of(s, 512)
    parts = sender.add(layout), sender.add_universe(30000, size)
    return shared(s, sender, clock, parts, (layout, size))


def shared_e131(s: Source) -> Light:
    layout = e131_layout(s)
    clock, sync = Clock(), 63999 if s.byte() & 1 else None
    cid = UUID(int=1)
    if s.byte() & 1:
        sender = captured(
            clock, lambda: SharedE131Sender(HOST, cid=cid, sync_universe=sync)
        )
    else:
        sender = captured(
            clock, lambda: SharedE131Sender.multicast(cid=cid, sync_universe=sync)
        )
    size = count_of(s, 512)
    parts = sender.add(layout), sender.add_universe(60000, size)
    return shared(s, sender, clock, parts, (layout, size))


def shared(
    s: Source,
    sender: SharedArtNetSender | SharedE131Sender,
    clock: Clock,
    parts: tuple[Part, Part],
    of: tuple[ArtNetLayout | E131Layout, int],
) -> Light:
    (layout, size), choice = of, s.byte()
    first, second = parts if choice & 1 else parts[::-1]
    if choice & 2:
        second.fill(
            bytes(size if choice & 1 else layout.pixel_count * layout._levels_each)
        )

    def send(frame: Frame) -> None:
        first.fill(frame)
        sender.send()
        if choice & 4:
            second.remove()

    return light_of(
        sender,
        send,
        clock,
        layout.pixel_count if choice & 1 else size,
        each=layout._levels_each if choice & 1 else 1,
        whole_levels=True,
        native=first._native.fill,
    )


def e131_layout(s: Source) -> E131Layout:
    pixels, (order, white, _), place = count_of(s, 1500), colors(s), placed(s)
    return E131Layout(
        pixels,
        # It may be beyond the first universe.
        start_channel=place.start + s.below(600),
        universe_size=place.size,
        pixels_per_device=place.group,
        pre_amble=place.before,
        post_amble=place.after,
        color_order=order,
        white_mode=white,
    )


def e131(s: Source) -> Light:
    layout, clock = e131_layout(s), Clock()
    sync, has_groups = 63999 if s.byte() & 1 else None, bool(s.byte() & 1)
    make = E131Sender.multicast if has_groups else partial(E131Sender, HOST)
    sender = captured(
        clock,
        lambda: make(
            layout.pixel_count,
            start_channel=layout.start_channel,
            universe_size=layout.universe_size,
            pixels_per_device=layout.pixels_per_device,
            pre_amble=layout.pre_amble,
            post_amble=layout.post_amble,
            color_order=layout.color_order,
            white_mode=layout.white_mode,
            source_name="fuzz",
            cid=UUID(int=1),
            sync_universe=sync,
        ),
    )
    return light_of(
        sender,
        sender.send,
        clock,
        layout.pixel_count,
        each=layout._levels_each,
        native=sender._part.send,
    )


def nanoleaf(s: Source) -> Light:
    version, clock = 1 + s.below(2), Clock()
    pixels = count_of(s, 255 if version == 1 else 1000)
    panels = tuple(range(pixels))
    sender = captured(clock, lambda: NanoleafSender(HOST, panels, version=version))
    return light_of(sender, sender.send, clock, pixels)


def twinkly(s: Source) -> Light:
    pixels, clock = count_of(s, 600), Clock()
    sources = tuple(s.below(pixels) for _ in range(1 + s.below(min(pixels, 200))))
    if s.byte() & 1:
        sources = tuple(range(pixels))
    version = 1 + s.below(3) if len(sources) < 256 else 3
    profile: LedProfile = "RGBW" if s.byte() & 1 else "RGB"
    sender = captured(
        clock,
        lambda: TwinklySender(
            HOST,
            pixels,
            token=b"12345678",
            version=version,
            led_profile=profile,
            source_pixels=sources,
        ),
    )
    return light_of(sender, sender.send, clock, pixels, each=len(profile))


def lifx(s: Source) -> Light:
    pixels, clock = count_of(s, 500), Clock()
    tile = (1 + s.below(64), 1 + s.below(20)) if s.byte() & 1 else None
    leds = tile[0] * tile[1] * (1 + s.below(3)) if tile else 1 + s.below(300)
    choices = s.take(leds)
    sender = captured(
        clock,
        lambda: LifxSender(
            HOST,
            pixels,
            serial=b"123456",
            source=2,
            tile_size=tile,
            source_pixels=tuple(None if c == 255 else c % pixels for c in choices),
        ),
    )
    return light_of(sender, sender.send, clock, pixels)


def wiz(s: Source) -> Light:
    runs, clock = s.below(13), Clock()
    off = bool(s.byte() & 1)
    sender = captured(
        clock,
        lambda: WizSender(HOST, run_widths=(1,) * runs or None, off_for_black=off),
    )
    return light_of(sender, sender.send, clock, max(runs, 1))


def yeelight(s: Source) -> Light:
    methods: tuple[YeelightMethod, ...] = ("set_scene", "bg_set_scene", "bg_set_rgb")
    method, clock = methods[s.below(3)], Clock()
    sender = captured(clock, lambda: YeelightSender(HOST, method=method))
    sender._engine.connect()
    sender._engine._test_answer(
        b'{"method":"udp_sess_token","params":{"token":"' + b"0aF9" * 8 + b'"}}'
    )
    return light_of(sender, sender.send, clock, 1)


def hue(s: Source) -> Light:
    """Without a bridge, which python_dtls has: what happens to a frame before that."""
    pixels = 1 + s.below(50)
    sender = HueSender(
        HOST,
        tuple(range(pixels)),
        psk_identity=b"id",
        client_key=bytes(16),
        entertainment_id=str(UUID(int=7)),
    )

    def send(frame: Frame) -> None:
        try:
            sender.send(frame)
        except RuntimeError:
            pass  # there is no session

    return Light(
        pixels,
        send,
        list,
        lambda blackout: sender.close(blackout=blackout),
        native=lambda frame, kind, count: sender._engine.send(frame),
    )


def dmx_usb_pro(s: Source) -> Light:
    encoder = DmxUsbProEncoder(ports=2)
    order, white, each = colors(s)
    layout = DmxUsbProLayout(
        1 + s.below(100),
        port=1 + s.below(2),
        start_channel=1 + s.below(100),
        color_order=order,
        white_mode=white,
    )
    part = encoder.add(layout)

    def close(blackout: bool) -> None:
        if blackout:
            assert not any(encoder.blackout()[5:517]), "not dark"
        part.remove()

    return Light(
        layout.pixel_count,
        part.fill,
        lambda: [encoder.encode()],
        close,
        each=each,
        native=lambda frame, kind, count: part._native.fill(frame),
    )


def encoder(s: Source) -> Light:
    which, sent = s.below(8), deque[bytes](maxlen=100)
    pixels = 1 + s.below((256, 256, 256, 20, 255, 256, 256, 1)[which])
    order, white, each = colors(s)
    if which != 1:
        white, each = None, 3  # only AWA has one
    ids = tuple(range(pixels))
    permutation = tuple(reversed(ids))
    gather = encoders.RGBGather(permutation, color_order=order)
    of_protocol: tuple[Callable[[Frame], bytes], ...] = (
        lambda f: encoders.encode_adalight(f, color_order=order),
        lambda f: encoders.encode_awa(f, color_order=order, white_mode=white),
        lambda f: encoders.encode_openrgb(f, 9),
        lambda f: encoders.encode_hue(f, ids, entertainment_id=str(UUID(int=7))),
        lambda f: encoders.encode_govee(f),
        lambda f: encoders.encode_nanoleaf_anim_data(f, ids).encode(),
        gather.encode,
        lambda f: encoders.encode_yeelight(f, method="bg_set_rgb"),
    )
    encode = of_protocol[which]
    model: Callable[[bytes], list[bytes]] | None = None
    if which == 0:
        high, low = divmod(pixels - 1, 256)
        head = b"Ada" + bytes([high, low, high ^ low ^ 0x55])
        model = lambda levels: [head + colored(levels, order, None)]
    elif which == 2:
        size = (pixels * 4 + 6).to_bytes(4, "little")
        start = b"ORGB\x09\0\0\0\x1a\x04\0\0" + size * 2 + pixels.to_bytes(2, "little")
        model = lambda levels: [start + colored(levels, "RGB", "zero")]
    elif which == 6:
        model = lambda levels: [
            b"".join(
                colored(levels[i * 3 : i * 3 + 3], order, None) for i in permutation
            )
        ]

    def send(frame: Frame) -> None:
        sent.append(encode(frame))

    def call(frame: object, kind: int, count: int) -> object:
        identifier = str(UUID(int=7)).encode()
        return (
            lambda: _native.encode_adalight(frame, kind, count, order),
            lambda: _native.encode_awa(frame, kind, count, order, white, None),
            lambda: _native.encode_openrgb(frame, kind, count, 9),
            lambda: _native.encode_hue(frame, kind, count, identifier, ids, 1),
            lambda: _native.encode_govee(frame, kind, count, True),
            lambda: _native.encode_nanoleaf_anim_data(frame, kind, count, 2, ids),
            lambda: gather._engine.encode(frame, kind),
            lambda: _native.encode_yeelight(frame, kind, "set_scene", 1, True),
        )[which]()

    return Light(
        pixels,
        send,
        lambda: list(sent),
        lambda blackout: None,
        model,
        each=each,
        native=call,
    )


LIGHTS = (
    ddp,
    opc,
    realtime,
    osc,
    artnet,
    e131,
    nanoleaf,
    twinkly,
    lifx,
    wiz,
    yeelight,
    dmx_usb_pro,
    encoder,
    shared_artnet,
    shared_e131,
    hue,
)


class Calling:
    """A buffer whose exporter calls the same light again, when it is asked and let go."""

    def __init__(self, light: Light, levels: bytes, how: int) -> None:
        self.light = light
        self.levels = levels
        self.how = how
        self.busy = False

    def again(self) -> None:
        if self.busy:
            return
        self.busy = True
        try:
            if self.how < 2:
                self.light.close(self.how == 1)
            output = self.light.output
            if output and self.how == 2:
                output.connect(0)
            if output and self.how == 3:
                output.service()
            if output and self.how == 5:
                output.service(now=True)
            self.light.send(self.levels)
        except ORDINARY:
            pass
        self.busy = False

    def __buffer__(self, flags: int) -> memoryview:
        self.again()
        return memoryview(bytearray(self.levels))

    def __release_buffer__(self, view: memoryview) -> None:
        self.again()
        view.release()


class Liar(np.ndarray[tuple[int, ...], np.dtype[np.uint8]]):
    """An array that says it has another shape and size."""

    def __getattribute__(self, name: str, /) -> object:
        return {"size": 3, "shape": (1, 3)}.get(name) or super().__getattribute__(name)


def valid_frame(s: Source, light: Light, levels: bytes, each: int) -> Frame:
    """These levels in one of the forms that every sender takes."""
    rgb = np.frombuffer(levels, np.uint8).reshape(-1, each)
    kind = s.below(18)
    part = 0 if light.whole_levels else s.below(4) / 4
    if kind == 0:
        return levels
    if kind == 1:
        return bytearray(levels)
    if kind == 2:
        return memoryview(bytearray(b"\x55" + levels + b"\x55"))[1:-1]
    if kind == 3:
        return rgb
    if kind in (4, 5):
        wide = np.float32 if kind == 4 else np.float64
        return rgb.astype(wide) + wide(part)
    if kind == 6:
        names = ("i2", ">u2", "<i4", ">i4", "u4", "i8", ">u8", "u8")
        return rgb.astype(names[s.below(len(names))])
    if kind == 7:
        return np.asfortranarray(rgb.astype(np.float32) + np.float32(part))
    if kind == 8:
        return rgb[::-1].copy()[::-1]
    if kind == 9:
        return np.repeat(rgb.astype(np.float64), 2, axis=0)[::2]
    if kind == 10:
        # Not aligned.
        raw = bytearray(1 + len(levels) * 8)
        raw[1:] = (rgb.astype(np.float64) + part).tobytes()
        return np.frombuffer(raw, np.float64, len(levels), 1).reshape(-1, each)
    if kind in (11, 12):
        return (rgb.astype(np.float64) + part).astype(">f4" if kind == 11 else ">f8")
    if kind == 13:
        return rgb.astype(np.float16) + np.float16(part)
    if kind == 14:
        return rgb.astype(np.longdouble) + np.longdouble(part)
    if kind == 15:
        wide = (rgb.astype(np.float32) + np.float32(part)).reshape(-1, each)
        wide.setflags(write=False)
        return wide
    if kind == 16:
        pages = mmap.mmap(-1, len(levels))
        pages[:] = levels
        return np.frombuffer(pages, np.uint8).reshape(-1, each)
    # With nothing around it: a read outside is found at once.
    return np.array(rgb, order="C")


def odd_frame(s: Source, light: Light, levels: bytes, each: int) -> object:
    """What a sender may take or refuse, but has to survive."""
    rgb = np.frombuffer(levels, np.uint8).reshape(-1, each)
    kind = s.below(24)
    size = len(levels)
    if kind == 0:
        return levels[: s.below(size)]
    if kind == 1:
        return levels + b"1"
    if kind == 2:
        formats = ("c", "b", "B", "?")
        return memoryview(levels).cast(formats[s.below(4)])
    if kind == 3:
        return memoryview(levels).cast("B", (size // each, each))
    if kind == 4:
        return memoryview(levels)[::-1]
    if kind == 5:
        return memoryview(levels[:1]).cast("B", ())
    if kind in (6, 7):
        return Calling(light, levels, s.below(6))
    if kind == 8:
        wild = (np.nan, np.inf, -np.inf, -1.0, 256.0, 1e300, -2147483649.0, 9.3e18)
        floats = rgb.astype(np.float64)
        floats.flat[s.below(size)] = wild[s.below(len(wild))]
        with np.errstate(over="ignore"):
            return floats.astype(("d", "f", "e", "g")[s.below(4)])
    if kind == 9:
        return rgb.astype(np.int64) * -(10 ** s.below(18))
    if kind == 10:
        return rgb.view(Liar)
    if kind == 11:
        return np.zeros(
            (size // each, each),
            dtype=("V3", "S0", "V0", "U1", "O", "M8[s]", "c8", "?")[s.below(8)],
        )
    if kind == 12:
        return np.zeros((size // each, 0, each), np.uint8)
    if kind == 13:
        return np.broadcast_to(np.float32(7), (size // each, each))
    if kind == 14:
        return rgb.reshape(-1)
    if kind == 15:
        return array.array("BbHfdq"[s.below(6)], [1] * size)
    if kind == 16:
        types = (
            ctypes.c_ubyte,
            ctypes.c_float,
            ctypes.c_double,
            ctypes.c_float.__ctype_be__,
        )
        return (types[s.below(4)] * size)()
    if kind == 17:
        view = memoryview(levels)
        view.release()
        return view
    if kind == 18:
        return mmap.mmap(-1, size)
    if kind == 19:
        return (None, 7, "a" * size, [1] * size, object(), np.uint8(3))[s.below(6)]
    if kind == 20:
        return np.ma.masked_array(rgb)
    if kind in (21, 22):
        # Its fields fit, but for what the fuzzer changes.
        sizes = (1, 4, 8, 0, -1, 3, size)
        item = sizes[s.below(len(sizes))]
        shape = [size // (item if item > 0 else 1)]
        if s.byte() & 1:
            shape = [
                (0, 1, -1, size // 3, 3, 1 << 62)[s.below(6)] for _ in range(s.below(5))
            ]
        strides = [(item, 1, 0, -1, 3, -(1 << 62))[s.below(6)] for _ in shape]
        suboffsets = [s.below(3) - 1 for _ in shape] if s.byte() % 4 == 0 else None
        formats = ("B", "f", "d", None, "", ">f", "<d", "@B", "ddd", "q")
        exporter = globals()["Exporter"](
            levels, s.below(8), item, formats[s.below(10)], shape, strides, suboffsets
        )
        try:
            # A memoryview hands the fields on, and is a type that senders trust more.
            return memoryview(exporter) if s.byte() & 1 else exporter
        except ORDINARY:
            return exporter
    return rgb.T


def describe(frame: Frame) -> str:
    if isinstance(frame, np.ndarray):
        return f"{frame.dtype.str} {frame.shape} {frame.strides}"
    return type(frame).__name__


def difference(ours: list[bytes], theirs: list[bytes]) -> str:
    if len(ours) != len(theirs):
        return f"{len(ours)} packets, not {len(theirs)}"
    for number, (a, b) in enumerate(zip(ours, theirs, strict=True)):
        if a != b:
            at = next((i for i, (x, y) in enumerate(zip(a, b)) if x != y), -1)
            return f"packet {number}, byte {at}: {a[at : at + 8]!r}, not {b[at : at + 8]!r}"
    return "none"


def other_call(s: Source, lights: list[Light]) -> bool:
    """Time goes by, and then something else than a frame. True if that asked for the newest
    frame again."""
    later, what = s.below(40) / 10, s.byte()
    call, now = what % 4, what >= 128
    for light in lights:
        light.clock.now += later
        if light.output is None:
            continue
        if call == 0:
            light.output.service(now=now)
        elif call == 1:
            try:
                light.output.connect(0)
            except TimeoutError:
                pass  # the lamp was asked for a new session
        elif call == 2:
            assert light.output.connected is not light.output.closed
    return call == 0 and now


def newest_levels(packets: list[bytes], is_artnet: bool) -> dict[int, bytes]:
    """What a receiver shows: the levels of the last packet for each universe."""
    shown: dict[int, bytes] = {}
    for packet in packets:
        if is_artnet and packet[8:10] == b"\x00\x50":
            shown[int.from_bytes(packet[14:16], "little")] = packet[18:]
        elif not is_artnet and packet[18:22] == b"\0\0\0\x04":
            shown[int.from_bytes(packet[113:115], "big")] = packet[126:]
    return shown


def all_packets(sender: SharedArtNetSender | SharedE131Sender) -> list[bytes]:
    return [packet for packet, _ in sender._engine.captures()]


def universes(s: Source) -> None:
    """Lights come to the same few universes, get frames and go. After each step a receiver
    shows what the last send() had, without the lights that are gone. service(now=True)
    repeats all of that, and what was filled in since waits for the next send()."""
    clock, is_artnet, sync = Clock(), bool(s.byte() & 1), bool(s.byte() & 1)
    sender: SharedArtNetSender | SharedE131Sender
    if is_artnet:
        sender = captured(clock, lambda: SharedArtNetSender(HOST, sync=sync))
    else:
        sender = captured(
            clock,
            lambda: SharedE131Sender(
                HOST, cid=UUID(int=1), sync_universe=9 if sync else None
            ),
        )
    lights: dict[Part, bytes | None] = {}
    sent: dict[Part, bytes] = {}
    for _ in range(s.below(32)):
        what, clock.now = s.byte(), clock.now + s.below(20) / 10
        step, now = what % 8, what >= 128
        if step < 2:
            universe, size = 1 + s.below(3), 1 + s.below(512)
            pixels, start = 1 + s.below(200), 1 + s.below(512)
            try:
                if step == 0:
                    part = sender.add_universe(universe, size)
                elif isinstance(sender, SharedArtNetSender):
                    layout = ArtNetLayout(
                        pixels,
                        universe=universe,
                        start_channel=start,
                        universe_size=size,
                        even_packet_size=bool(s.byte() & 1),
                    )
                    part = sender.add(layout)
                else:
                    part = sender.add(
                        E131Layout(
                            pixels,
                            universe=universe,
                            start_channel=start,
                            universe_size=size,
                        )
                    )
            except ValueError:
                continue  # another one has some of the channels
            lights[part] = None
        elif step < 5 and lights:
            part = list(lights)[s.below(len(lights))]
            if step == 2:
                part.remove()
                del lights[part]
                sent.pop(part, None)
            else:
                lights[part] = s.take(len(part.layout.channel_positions))
                part.fill(cast(bytes, lights[part]))
        elif step == 5:
            before = all_packets(sender)
            sender.service(now=now)
            if now:
                repeated = newest_levels(all_packets(sender)[len(before) :], is_artnet)
                numbers = {
                    position // part.layout.universe_size
                    for part in sent
                    for position in part.layout.channel_positions
                }
                assert numbers <= set(repeated), "a universe is not repeated"
                assert set(repeated) <= set(newest_levels(before, is_artnet)), (
                    "a universe that send() has never sent"
                )
        else:
            sender.send()
            sent = {part: levels for part, levels in lights.items() if levels}
        show(sender, is_artnet, sent)
    blackout = bool(s.byte() & 1)
    sender.close(blackout=blackout)
    show(sender, is_artnet, {} if blackout else sent)


def show(
    sender: SharedArtNetSender | SharedE131Sender,
    is_artnet: bool,
    sent: dict[Part, bytes],
) -> None:
    shown = newest_levels(all_packets(sender), is_artnet)
    expected = {universe: bytearray(512) for universe in shown}
    for part, levels in sent.items():
        size = part.layout.universe_size
        for position, level in zip(part.layout.channel_positions, levels, strict=True):
            universe, channel = divmod(position, size)
            expected[universe][channel] = level
    for universe, short in shown.items():
        levels, model = short.ljust(512, b"\0"), bytes(expected[universe])
        name = f"universe {universe} of {'Art-Net' if is_artnet else 'sACN'}"
        assert levels == model, f"{name} shows {difference([levels], [model])}"


def run(data: bytes) -> None:
    s = Source(data)
    first = s.byte()
    if first >= 240:
        universes(s)
        return
    make = LIGHTS[first % len(LIGHTS)]
    settings = s.at
    try:
        light = make(s)
    except ValueError:
        return  # settings that don't go together
    twin: Light | None = make(Source(data, settings))
    newest: bytes | None = None
    for turn in range(1 + s.below(4)):
        if s.byte() % 3 == 0:
            before = len(light.packets()) if twin and light.model else 0
            try:
                again = other_call(s, [light, twin] if twin else [light])
            except RuntimeError:
                assert twin is None, "a sender that is open refused a call"
                again = False
            if again and twin and light.model and light.output:
                packets = light.packets()[before:]
                model = light.model(newest) if newest else []
                assert packets == model, (
                    f"{make.__name__} repeats another frame: {difference(packets, model)}"
                )
        each = light.each
        if light.native and s.byte() % 4 == 0:
            form = odd_frame if s.byte() & 1 else valid_frame
            kind, count = s.below(8), light.pixels + s.below(4) - 1
            # With white a frame may have the channels as they go out.
            each = 4 if s.byte() % 4 == 0 else each
            levels = s.take(light.pixels * each)
            try:
                light.native(form(s, light, levels, each), kind, count)
            except ORDINARY:
                pass
            twin = None
            continue
        levels = s.take(light.pixels * each)
        if s.byte() % 3 == 0:
            try:
                light.send(cast(Frame, odd_frame(s, light, levels, each)))
            except ORDINARY:
                pass
            twin = None  # the two may have sent something else now
            continue
        frame = valid_frame(s, light, levels, each)
        before = len(light.packets()) if twin and light.model else 0
        try:
            light.send(frame)
        except RuntimeError:
            assert twin is None, "a sender that is open refused a valid frame"
            continue
        if twin is None:
            continue
        twin.send(levels)
        newest = levels
        packets, plain = light.packets(), twin.packets()
        about = f"{make.__name__}, {light.pixels} LEDs, turn {turn}, {describe(frame)}"
        assert packets == plain, (
            f"another form, other packets: {about}: {difference(packets, plain)}"
        )
        if light.model is not None:
            packets, model = packets[before:], light.model(levels)
            assert packets == model, (
                f"not as the model: {about}: {difference(packets, model)}"
            )
    blackout = bool(s.byte() & 1)
    light.close(blackout)
    last = light.packets()
    if twin:
        twin.close(blackout)
        assert last == twin.packets(), f"{make.__name__}: closed in another way"
    if light.output is None:
        return
    # Nothing goes out any more.
    light.output.service()
    light.output.service(now=True)
    try:
        light.send(bytes(light.pixels * light.each))
    except RuntimeError:
        assert light.output.closed and light.packets() == last
    else:
        raise AssertionError(f"{make.__name__}: a closed sender took a frame")


def one_level(packets: list[bytes], number: bytes, at: int, first: int) -> None:
    """All levels of the universe with this number, which stands at `at`, are of one frame."""
    for packet in packets:
        if packet[at : at + 2] == number:
            assert len(set(packet[first : first + 510])) == 1, "frames got mixed"


def shared_senders(stop: threading.Event) -> list[Callable[[], None]]:
    """What several threads do at once, each with one thing that it checks.

    All that they share is made here and kept: ThreadSanitizer doesn't see how Python hands
    an object from one thread to another, or finds out which one was the last to have it.
    """
    artnet_sender = discarding(lambda: SharedArtNetSender(HOST))
    e131_sender = discarding(lambda: SharedE131Sender(HOST, sync_universe=63999))
    numbers = iter(range(1 << 30))
    ddp_sender = discarding(lambda: DDPSender(HOST, 1000))
    gather = encoders.RGBGather(tuple(reversed(range(1000))))
    settings = bytes([1, 30, 1, 1, 1, 9, 1])
    lights = discarding(lambda: [make(Source(settings)) for make in LIGHTS])
    # Each is closed while other threads use it.
    short = discarding(
        lambda: [
            (SharedArtNetSender(HOST), SharedE131Sender(HOST)) for _ in range(3000)
        ]
    )
    closed = iter(range(len(short) - 1))
    # Without a GIL two threads can take a range beyond its end.
    one_by_one = threading.Lock()
    current = [0]

    # A bridge that never answers.
    bridge = socket.socket(socket.AF_INET, socket.SOCK_DGRAM)
    bridge.bind((HOST, 0))
    hue_sender = HueSender(
        HOST,
        (0, 1),
        psk_identity=b"id",
        client_key=bytes(16),
        entertainment_id=str(UUID(int=7)),
        port=bridge.getsockname()[1],
    )

    def waiting() -> None:
        while not stop.is_set():
            try:
                hue_sender.connect(0.05)
            except TimeoutError:
                pass
            try:
                hue_sender.service()
                hue_sender.send(bytes(6))
            except (RuntimeError, OSError):
                pass  # there is no session
        bridge.close()

    def add(sender: SharedArtNetSender | SharedE131Sender) -> Part:
        """Raises ValueError if another thread has these channels."""
        universe = 1 + next(numbers) % 900
        if isinstance(sender, SharedArtNetSender):
            return sender.add(ArtNetLayout(5, universe=universe))
        return sender.add(E131Layout(5, universe=universe))

    def parts(sender: SharedArtNetSender | SharedE131Sender) -> None:
        while not stop.is_set():
            try:
                part = add(sender)
            except ValueError:
                continue
            for level in range(20):
                part.fill(bytes([level]) * 15)
                sender.send()
            sender.service()
            part.remove()

    def same_part(
        sender: SharedArtNetSender | SharedE131Sender, part: Part
    ) -> Callable[[], None]:
        """Each part has a lock of its own, and the picture another one."""
        number, at, first = (1000).to_bytes(2, "little"), 14, 18
        if isinstance(sender, SharedE131Sender):
            number, at, first = (1000).to_bytes(2, "big"), 113, 126

        def work() -> None:
            while not stop.is_set():
                for level, kind in ((1, np.float32), (200, np.uint8), (30, np.float64)):
                    part.fill(np.full((170, 3), level, kind))
                    sender.send()
                    one_level(sender._engine.committed_copy(), number, at, first)

        return work

    def closing() -> None:
        while not stop.wait(0.05):
            with one_by_one:
                number = next(closed, None)
            if number is None:
                return
            current[0] = number + 1
            for sender in short[number]:
                sender.close(blackout=True)

    def beside_closing() -> None:
        while not stop.is_set():
            for sender in short[current[0]]:
                try:
                    part = add(sender)
                    part.fill(bytes(15))
                    sender.send()
                    sender.service(now=True)
                    part.remove()
                except (RuntimeError, ValueError):
                    pass  # it is closed, or the channels are taken

    def gathered() -> None:
        while not stop.is_set():
            for level in (1, 200):
                frame = np.full((1000, 3), level, np.float32)
                assert gather.encode(frame) == bytes([level]) * 3000, "frames got mixed"

    def one_sender() -> None:
        while not stop.is_set():
            ddp_sender.send(np.zeros((1000, 3), np.float64))
            ddp_sender.service(now=True)

    def every_light() -> None:
        while not stop.is_set():
            for light in lights:
                light.send(bytes(light.pixels * light.each))
                light.clock.now += 0.1
                if light.output:
                    light.output.service()

    return [
        partial(parts, artnet_sender),
        partial(parts, e131_sender),
        same_part(artnet_sender, artnet_sender.add(ArtNetLayout(170, universe=1000))),
        same_part(e131_sender, e131_sender.add(E131Layout(170, universe=1000))),
        closing,
        beside_closing,
        gathered,
        one_sender,
        every_light,
        waiting,
    ]


def threads(seconds: float, races: bool) -> None:
    """Several threads with the same senders. With races they also write into frames while
    these are sent, which callers must not do, but which must not harm the process."""
    stop = threading.Event()
    failures: list[BaseException] = []
    work = shared_senders(stop) * 2
    if races:
        gil = getattr(sys, "_is_gil_enabled", lambda: True)()
        frame = np.zeros((20000, 3), np.float64)
        buffer = bytearray(3000)
        small = discarding(lambda: DDPSender(HOST, 1000))
        artnet_sender = discarding(lambda: SharedArtNetSender(HOST))
        targets: list[tuple[Callable[[Frame], object], object]] = [
            (discarding(lambda: DDPSender(HOST, 20000)).send, frame),
            (small.send, buffer),
            # These copy the frame with the lock of a part.
            (artnet_sender.add(ArtNetLayout(20000)).fill, frame),
            (discarding(lambda: E131Sender(HOST, 20000)).send, frame),
        ]

        def write() -> None:
            while not stop.is_set():
                if gil:
                    # Without one this may free what is being copied, which callers must not do.
                    frame.resize((40000, 3), refcheck=False)
                    frame.resize((20000, 3), refcheck=False)
                frame[:] = np.nan
                frame[:] = 1.0
                try:
                    buffer.extend(b"1" * 5000)
                    del buffer[3000:]
                except BufferError:
                    pass  # it is being sent

        def send() -> None:
            while not stop.is_set():
                for take, data in targets:
                    try:
                        take(cast(Frame, data))
                    except (ValueError, BufferError):
                        pass  # its length changed on the way

        work += [write, send, send]

    def guarded(job: Callable[[], None]) -> None:
        try:
            job()
        except BaseException as error:  # noqa: BLE001  A Rust panic is one.
            failures.append(error)
            stop.set()

    running = [threading.Thread(target=guarded, args=(job,)) for job in work]
    for thread in running:
        thread.start()
    stop.wait(seconds)
    stop.set()
    for thread in running:
        thread.join()
    if failures:
        raise failures[0]


def main(arguments: list[str]) -> None:
    what, seconds = arguments[0], float(arguments[1])
    if what in ("threads", "races"):
        threads(seconds, what == "races")
        return
    assert what == "random", "random, threads or races"
    seed = int(arguments[2]) if len(arguments) > 2 else time.time_ns()
    print(f"seed {seed}", flush=True)
    numbers, end, runs = random.Random(seed), time.monotonic() + seconds, 0
    while time.monotonic() < end:
        run(numbers.randbytes(numbers.randrange(200)))
        runs += 1
    print(f"{runs} runs", file=sys.stderr)
