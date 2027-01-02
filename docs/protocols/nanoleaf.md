# Nanoleaf

`NanoleafSender` streams to the panels of one Nanoleaf controller over UDP.

```python
from led_protocols import NanoleafSender

panels = (101, 102, 103)  # from the controller, in the order of the frame

with NanoleafSender("192.0.2.10", panels) as light:
    light.send(bytes(9))  # red, green and blue for each of the 3 panels
```

It is used [like every sender](../senders.md), with the numbers of the panels in place of how many
there are. `service_interval` is `None`: the maker's document names no time after which the panels
let go. Call `service()` only after a `send` that raised an `OSError`: it sends that frame. Or call it with
`now=True` [after another program](../senders.md#after-another-program).

| Argument | Default | |
| --- | --- | --- |
| `host` | | The controller: a host name, an IPv4 address or an `IPv4Address`. |
| `panel_ids` | | A tuple of different numbers, one for each panel. |
| `port` | 60222 | The port that the controller listens on, see below. |
| `version` | 2 | The version of external control: 1 or 2. |

| `version` | Lights | Most panels | IDs |
| --- | --- | --- | --- |
| 1 | Light Panels | 255 | 0 to 255 |
| 2 | Canvas, Shapes, Elements, Lines, Blocks, Skylight and 4D | 8188, what fits one datagram | 0 to 65535 |

Take the version that your program asked for when it turned external control on. The maker's
document says in one place that Light Panels take version 2 as well, and in another that they
use version 1.

**With version 1 pass the `port` too.** Light Panels name it as `streamControlPort` in their
answer. The document has two such answers, one with 60222 and one with 60221, so the
default can be wrong there. With version 2 the port is 60222, and no answer names it.

A frame has one color for each panel. Levels outside 0 to 255
[are clamped](../frames.md#what-becomes-of-a-level). Version 1 sends one frame for each panel
(`nFrames` 1), white 0 and transition 1, and version 2 white 0 and transition 0.

The maker's document asks for at most 10 frames a second. The sender doesn't keep to
that by itself.

Your program finds the controller and its panels, and turns external control on over its HTTP
interface.

## Over HTTP

`encode_nanoleaf_anim_data(frame, panel_ids, version=2)` returns the `animData` text of a
custom effect, for controllers that get their frames as `PUT` requests to `/effects`. Your
program sends the request.

```python
from led_protocols.encoders import encode_nanoleaf_anim_data

text = encode_nanoleaf_anim_data(bytes([17, 34, 51]), (7,))
assert text == "1 7 1 17 34 51 0 0"
```

The text has the number of panels, then for each panel its ID, 1 (one frame), red, green,
blue, white 0 and transition 0, with single spaces between them. It takes the same panels,
frames and levels as `NanoleafSender`.

## Sources

- Nanoleaf's [Open API documentation](https://nanoleaf.atlassian.net/wiki/spaces/nlapid/pages/2789310530/Nanoleaf+Light+Panels+Open+API+Documentation),
  version 8 of 8 July 2026: everything here about the light. It also has the examples that the tests
  read with a [simulated light](../../tests/reference/nanoleaf/SOURCE.md).
