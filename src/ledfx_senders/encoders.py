"""Owned vendor frames; serial, SDK and encrypted sessions stay with callers.

RGB ndarrays have shape (N, 3). Unsigned byte buffers contain packed RGB.
Wrapping protocols truncate finite floats in [-2**31, 2**31) modulo 256;
finite floats outside that domain become zero. Nonfinite levels are rejected.
Hue instead preserves int-then-byte range checks and exception precedence.
Nanoleaf animData clamps finite levels to 0..255 then truncates, as
NanoleafSender does.
Callers must not mutate input until encoding returns.
"""

from typing import Literal, cast
from uuid import UUID

import numpy as np
from numpy.typing import NDArray

from ledfx_senders import _native
from ledfx_senders._validation import _integer
from ledfx_senders.frames import Frame

Policy = Literal["wrap", "strict", "clip"]


def _rgb(frame: Frame, limit: int, policy: Policy) -> tuple[Frame, int, int]:
    return _pixels(frame, 3, limit, policy)


def _pixels(
    frame: Frame, channels: int, limit: int, policy: Policy
) -> tuple[Frame, int, int]:
    """The frame as the engines take it, its numeric kind and its pixel count."""
    if isinstance(frame, (bytes, bytearray, memoryview)):
        view = memoryview(frame)
        if not view.c_contiguous or view.format != "B" or view.itemsize != 1:
            raise ValueError("expected contiguous unsigned bytes")
        count, tail = divmod(view.nbytes, channels)
        if tail or not 1 <= count <= limit:
            raise ValueError("invalid pixel count")
        return frame, 0, count
    if not isinstance(frame, np.ndarray):
        raise TypeError("expected pixel ndarray or unsigned byte buffer")
    if frame.ndim != 2 or frame.shape[1] != channels or not 1 <= len(frame) <= limit:
        raise ValueError(f"expected representable pixel shape (N, {channels})")
    dtype = frame.dtype
    if dtype.kind not in "buif":
        raise ValueError("unsupported channel dtype")
    if dtype.isnative and dtype.char in "Bfd":
        normalized = (
            frame
            if frame.flags.c_contiguous and frame.flags.aligned
            else np.require(frame, requirements=["C", "A"])
        )
        return normalized, {"B": 0, "f": 1, "d": 2}[dtype.char], len(frame)
    numeric = cast(NDArray[np.number | np.bool_], frame)
    finite = np.isfinite(numeric)
    if not finite.all():
        if policy == "strict":
            # Historical Hue first converts every channel with int(), before
            # appending any channel bytes. A later nonfinite value therefore
            # takes precedence over an earlier finite out-of-range value.
            int(numeric.ravel()[np.flatnonzero(~finite)[0]])
        raise ValueError("nonfinite channel level")
    if policy == "strict":
        valid = (
            ((numeric > -1) & (numeric < 256))
            if dtype.kind == "f"
            else ((numeric >= 0) & (numeric <= 255))
        )
        if not valid.all():
            raise ValueError("channel outside byte range")
    elif policy == "clip":
        frame = np.clip(frame, 0, 255)
    elif dtype.kind == "f":
        wide = np.asarray(frame, dtype=np.longdouble)
        valid = (wide >= np.longdouble(-2147483648)) & (
            wide < np.longdouble(2147483648)
        )
        frame = np.remainder(
            np.where(valid, np.trunc(wide), np.longdouble(0)), np.longdouble(256)
        )
    return np.ascontiguousarray(frame, dtype=np.uint8), 0, len(frame)


def _nanoleaf_layout(version: int, panel_ids: tuple[int, ...]) -> None:
    """NanoleafSender's layout rule; the caller has checked version is 1 or 2."""
    if not isinstance(panel_ids, tuple):
        raise TypeError("panel_ids must be an immutable tuple")
    maximum = 255 if version == 1 else 8188
    if not 1 <= len(panel_ids) <= maximum or len(set(panel_ids)) != len(panel_ids):
        raise ValueError("panel IDs must be unique and fit one datagram")
    for panel_id in panel_ids:
        _integer(panel_id, "panel ID", 0, 255 if version == 1 else 65535)


def _nanoleaf_frame(frame: Frame, panels: int) -> tuple[Frame, int, int]:
    """One clamped RGB level per configured panel, as NanoleafSender sends."""
    normalized, kind, count = _rgb(frame, panels, "clip")
    if count != panels:
        raise ValueError("RGB shape must match every configured panel")
    return normalized, kind, count


def encode_adalight(frame: Frame, color_order: str) -> bytes:
    """Adafruit inclusive u16 count (N-1), checksum and ordered RGB."""
    if color_order not in ("RGB", "RBG", "GRB", "GBR", "BRG", "BGR"):
        raise ValueError("invalid RGB order")
    data, kind, count = _rgb(frame, 65536, "wrap")
    return _native.encode_adalight(data, kind, count, color_order)


def encode_openrgb(frame: Frame, device_id: int) -> bytes:
    """OpenRGB protocol-v3 UPDATELEDS packet for a little-endian session."""
    _integer(device_id, "device_id", 0, 2**32 - 1)
    data, kind, count = _rgb(frame, 65535, "wrap")
    return _native.encode_openrgb(data, kind, count, device_id)


def encode_hue(
    frame: Frame, entertainment_id: str, channel_ids: tuple[int, ...], sequence: int
) -> bytes:
    """HueStream v2 bytes for the caller's DTLS session."""
    if not isinstance(entertainment_id, str) or len(entertainment_id) != 36:
        raise ValueError("entertainment_id must be an ASCII UUID")
    try:
        if str(UUID(entertainment_id)) != entertainment_id.lower():
            raise ValueError("invalid UUID")
        identifier = entertainment_id.encode("ascii")
    except (ValueError, UnicodeError) as exc:
        raise ValueError("entertainment_id must be an ASCII UUID") from exc
    _integer(sequence, "sequence", 0, 255)
    if not isinstance(channel_ids, tuple):
        raise TypeError("channel_ids must be an immutable tuple")
    for channel in channel_ids:
        _integer(channel, "channel ID", 0, 255)
    data, kind, count = _rgb(frame, 256, "strict")
    if len(channel_ids) != count or len(set(channel_ids)) != count:
        raise ValueError("channel IDs must uniquely match RGB pixels")
    return _native.encode_hue(data, kind, count, identifier, channel_ids, sequence)


def encode_govee(frame: Frame, stretch: bool) -> bytes:
    """Complete current LedFx Razer JSON envelope for the existing socket."""
    if type(stretch) is not bool:
        raise TypeError("stretch must be bool")
    data, kind, count = _rgb(frame, 255, "wrap")
    return _native.encode_govee(data, kind, count, stretch)


def encode_nanoleaf_anim_data(
    frame: Frame, version: int, panel_ids: tuple[int, ...]
) -> str:
    """Nanoleaf custom-display animData, as LedFx's TCP mode sends it.

    The text is ``"<panels> <id> 1 <r> <g> <b> 0 0 ..."`` in panel_ids order:
    one frame per panel, white 0, transition 0, for the caller's HTTP PUT. Layout and frame checks are NanoleafSender's. Levels
    clamp to 0..255 then truncate, so a huge level becomes 255 rather than 0;
    NaN and infinite levels raise ValueError.
    """
    _integer(version, "version", 1, 2)
    _nanoleaf_layout(version, panel_ids)
    data, kind, count = _nanoleaf_frame(frame, len(panel_ids))
    return _native.encode_nanoleaf_anim_data(data, kind, count, version, panel_ids)


class RGBGather:
    """Cached RGB permutation; SDK authentication and chunking remain external."""

    def __init__(self, permutation: tuple[int, ...]) -> None:
        if not isinstance(permutation, tuple):
            raise TypeError("permutation must be an immutable tuple")
        count = len(permutation)
        if not 1 <= count <= 1_000_000:
            raise ValueError("invalid RGB count")
        for index in permutation:
            _integer(index, "pixel index", 0, count - 1)
        if len(set(permutation)) != count:
            raise ValueError("indices must form a complete permutation")
        self._count = count
        self._engine = _native.RGBGather(permutation)

    def encode(self, frame: Frame) -> bytes:
        normalized, kind, count = _rgb(frame, self._count, "wrap")
        if count != self._count:
            raise ValueError("RGB shape must match permutation")
        return self._engine.encode(normalized, kind)
