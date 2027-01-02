# LIFX

`LifxSender` sends frames to one LIFX strip or tile device over UDP. A strip must support
extended multizone messages. Single bulbs are not supported.

```python
from led_protocols import LifxSender

serial = bytes.fromhex("d073d5010203")

with LifxSender("192.0.2.10", 82, serial=serial) as strip:
    if not strip.send(bytes(82 * 3)):  # red, green and blue for each of the 82 zones
        print("The light is behind: this frame was dropped.")

# Two tiles of 64 LEDs
with LifxSender("192.0.2.10", 128, serial=serial, tile_size=(8, 8)) as tiles:
    tiles.send(bytes(128 * 3))
```

It is used [like every sender](../senders.md). A light keeps the last frame, but
[that may not be your last one](#pace): so `service_interval` is 1 second.

| Argument | Default | |
| --- | --- | --- |
| `host` | | The light: a host name, an IPv4 address or an `IPv4Address`. |
| `pixel_count` | | The LEDs in a frame, 1 to 1,000,000. |
| `serial` | | The light's 6 bytes. |
| `source` | `None` | A number that names this sender to the light, 2 to 4,294,967,295. `None` chooses one at random. |
| `tile_size` | `None` | `(width, height)` of each tile, up to 64 by 255, or `None` for a strip. |
| `source_pixels` | `None` | A tuple with the frame's LED for each LED of the light, or `None` in it for one that stays dark. Without it the light shows the frame in its own order. |
| `port` | 56700 | |

A light's own order is tile by tile and row by row. That is not what you see if tiles are turned
or don't hang in a row: the light reports where each one is, and `source_pixels` puts that right. It
may name an LED twice and leave some out. A strip has at most 65,535 zones, and a chain at most
255 tiles, all of the same size.

## Pace

The light acknowledges one packet of each frame. While two frames of the last second wait
for that, `send` drops the frame and returns `False`. So a light that falls behind shows the
newest frame instead of a queue of old ones, and one that never answers gets two frames a
second. The dark picture of `close(blackout=True)` doesn't wait.

LIFX once advised [at most 20 messages a
second](https://github.com/LIFX/lifx-protocol-docs/blob/3de97af19703d49a97246267f08dbfd143118db0/README.md#limits)
to a device. Its newer description warns of "excessive message rates" without a number, and advises
an acknowledgement for each message that changes the light. The sender's pace, with one for each
frame, is that of
[lifx-async](https://github.com/Djelibeybi/lifx-async/tree/d54f7b427e3831eb34cdf9d2b950f7e03b66fc79).
A light that acknowledges at once can get more than 20 messages a second. If you want to keep to 20,
send fewer frames: a strip of more than 82 zones takes several messages for each, and so does a
chain of tiles.

If the last frame of your program is a dropped one, the light goes on showing an older one. Call
`service()` then: it sends the newest frame once the light has answered, or once its answer is 0.8
seconds late. It does nothing if that frame went out already, unless you
[ask for that](../senders.md#after-another-program).

## Levels and packets

Levels outside 0 to 255 [are clamped](../frames.md#what-becomes-of-a-level). Colors go out as
hue, saturation and brightness at 3500 kelvin, without a fade.

A strip gets `SetExtendedColorZones`, with 82 zones each. A tile of up to 64 pixels gets one
`Set64`. A larger one, such as a Ceiling, is drawn out of sight in several and shown by
`CopyFrameBuffer`.

The tests compare the packets with recorded ones of lifx-async, and the colors with the
[maker's description](https://lan.developer.lifx.com/docs/representing-color-with-hsbk).

Your program finds the light and its layout, and turns it on. The light's answer to `GetService`
has its port, which LIFX says is usually 56700 but need not be. Whether a light takes these
messages is in the maker's list of products: a strip needs "extended linear zones", a tile
"matrix zones".

## What is not known

These need a real light. If you have one, please
[tell us](https://github.com/LedFx/led-protocols/issues) which model it is, its firmware, and what
you saw.

- **How many messages a second it stands.** The advice of 20 is older than strips with extended
  zones and than tiles.
- **Whether a strip of more than 82 zones shows a frame in parts.** Each message applies at once, as
  lifx-async sends it. LIFX also has a value `NO_APPLY`, with which all zones could change together
  at the last message. The sender doesn't use it: if the last message got lost, the strip would show
  nothing of the frame, and it isn't known whether the parts can be seen.

## Sources

- LIFX's [description of the LAN protocol](https://lan.developer.lifx.com/docs/introduction), which
  has no version, as it was on 2 January 2027: the header and its reserved numbers, acknowledgements,
  the three messages, and colors.
- LIFX's [older description](https://github.com/LIFX/lifx-protocol-docs/blob/3de97af19703d49a97246267f08dbfd143118db0/README.md#limits),
  last changed in August 2015: 20 messages a second. The newer one leaves that out.
- LIFX's [list of messages](https://github.com/LIFX/public-protocol/blob/9289015784bd338a546ce4fe67daa1df0b2abfcd/protocol.yml):
  the fields and their sizes.
- [lifx-async](https://github.com/Djelibeybi/lifx-async/tree/d54f7b427e3831eb34cdf9d2b950f7e03b66fc79)
  7.11.2, which LIFX doesn't make: two frames in flight, and one acknowledgement for each frame.
- [lifx-emulator](https://github.com/Djelibeybi/lifx-emulator/tree/4c2dc2ccfbfef17232568ecc37b27d009d5febbe):
  the [simulated light](../../tests/reference/lifx/SOURCE.md) of the tests.
