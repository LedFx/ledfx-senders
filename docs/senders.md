# How every sender works

```python
from led_protocols import DDPSender

with DDPSender("192.0.2.10", 100) as light:
    light.send(bytes(300))  # red, green and blue for each of the 100 LEDs
```

Every sender works like this: [`ArtNetSender`](protocols/artnet.md),
[`DDPSender`](protocols/ddp.md), [`E131Sender`](protocols/e131.md), [`HueSender`](protocols/hue.md),
[`LifxSender`](protocols/lifx.md), [`NanoleafSender`](protocols/nanoleaf.md),
[`OPCSender`](protocols/opc.md), [`OSCSender`](protocols/osc.md),
[`TwinklySender`](protocols/twinkly.md), [`UDPRealtimeSender`](protocols/udp_realtime.md),
[`WizSender`](protocols/wiz.md) and [`YeelightSender`](protocols/yeelight.md). So do the
[shared senders](shared_universes.md), but they have no `pixel_count`, and their `send` takes no
frame.

The light's address comes first, and then the number of LEDs. All other settings have names and
defaults. `led_protocols.Sender` is the type of
all senders for one light. The shared senders have their own.

The address is a host name, an IPv4 address or an `ipaddress.IPv4Address`. A host name is looked up
once, when the sender is made. An empty address and `0.0.0.0`, which would be your own computer, raise
`ValueError`. So does an `IPv6Address`: only `HueSender` sends over IPv6, and it takes no host names.

Some lights need more, or something else:

| | |
| --- | --- |
| `HueSender(host, channel_ids, psk_identity=..., client_key=..., entertainment_id=...)` | The numbers of the channels, one for each LED in a frame. `host` is numeric. |
| `LifxSender(host, pixel_count, serial=...)` | Its `serial` has no default. |
| `NanoleafSender(host, panel_ids)` | The numbers of the panels, one for each LED in a frame. |
| `TwinklySender(host, pixel_count, token=...)` | Its `token` has no default. |
| `WizSender(host)` | One LED, or the number of `run_widths`. |
| `YeelightSender(host, method=...)` | One LED. |

| | |
| --- | --- |
| `send(frame)` | Sends a [frame](frames.md). Gives `True` if something went out, and `False` if the sender left the frame out, as unchanged or as too early. If the system takes no more packets, it waits [200 ms at most](sending.md) and then raises [`OSError`](errors.md). |
| `connect(timeout=5.0)` | Opens the way to the light. `with` does it, and so does the first `send`, but [not for Hue and Yeelight](#lights-with-a-session). |
| `service(now=False)` | Sends the newest frame again if that is due. See below. |
| `service_interval` | How often to call `service()` at least, in seconds, or `None` if never. |
| `close(blackout=False)` | Ends the sender for good. `with` does it. The light keeps what it shows, but sACN [ends its stream](protocols/e131.md#synchronization-discovery-and-the-end). |
| `connected` | Whether the way to the light is open. With Hue and Yeelight that is a session. With the others it doesn't say that the light is there. |
| `closed` | Whether `close` was called. |
| `pixel_count` | The LEDs in a frame. |

## A picture that stands still

Some lights go back to their own effect if nothing comes for a while. If your program has no new
frame, call `service()` every `service_interval` seconds, or more often:

```python
import time

from led_protocols import DDPSender

with DDPSender("192.0.2.10", 100) as light:
    light.send(bytes([255, 0, 0]) * 100)
    for _ in range(3):
        time.sleep(light.service_interval or 1)
        light.service()
```

Then one lost packet does no harm, also if your calls come up to 5% late. That holds for every light
that is known to let go after some seconds.

`service` sends the newest frame that you gave to `send`, and only if nothing went out for four fifths
of `service_interval`, or 0.8 seconds in sACN. So a call that comes a little early is not in vain. It
doesn't wait for that if the newest frame has not gone out yet:

- `send` raised an `OSError`.
- `send` gave `False` because the frame came too soon. LIFX, WiZ and Yeelight lights don't take every
  one.

A frame that `send` refused with a `ValueError` doesn't count. Before the first frame and after
`close()` `service` does nothing. It raises [the errors of `send`](errors.md).

Two protocols differ. LIFX lights keep their picture, so `service()` only sends them a frame that they
have not had yet. And sACN needs the calls also while frames go out, to
[announce its universes](protocols/e131.md#synchronization-discovery-and-the-end).

### After another program

If another program or another sender has written to the same light, it shows their picture until your
next frame goes out. That can take a while if your picture stands still: some senders leave out a frame
that hasn't changed, and a repeat isn't due yet. `service(now=True)` sends the newest frame again at
once. For example, when one sender takes over from another:

```python
from led_protocols import E131Sender

frame = bytes([255, 0, 0]) * 100
old = E131Sender("192.0.2.10", 100)
old.send(frame)

new = E131Sender("192.0.2.10", 100, priority=120)
new.send(frame)
old.close(blackout=True)  # its last packets are dark
new.service(now=True)
new.close()
```

Every sender has it, also those whose `service_interval` is `None`. All else stays as above: it
does nothing before the first frame, and the next repeat is due as after any frame. WiZ, LIFX and
Yeelight lights that can't take the frame yet get it with a later `send` or `service`.

## Lights with a session

Hue and Yeelight first have to open a session. There `connect()` waits for the light's answer, for
`timeout` seconds at most, and then raises `TimeoutError`. With `timeout=0` it doesn't wait, so it
raises that at once unless there is a session. `send` doesn't connect by itself: before
`connect()` it raises `RuntimeError`.

A session can end, for example when the light loses power. `connected` is `False` then. Call
`connect()` again on the same sender, and `service()` brings the last picture back.

## Dark at the end

`close(blackout=True)` first sends one frame with all LEDs off. If the light is gone it gives up
without an error. UDP has no answer, so the frame can get lost. In Art-Net and sACN, whose nodes may
show the last levels for good, it goes out three times.

After `close`, `send` and `connect` raise `RuntimeError`. A second `close` does nothing.

## Types

The package has type hints, and `led_protocols` has the types that you need to write your own:

```python
from led_protocols import ColorOrder, DDPSender, Host, Sender


def open_light(host: Host, color_order: ColorOrder, port: int = 4048) -> Sender:
    return DDPSender(host, 100, port=port, color_order=color_order)


with open_light("192.0.2.10", "GRB") as light:
    light.send(bytes(300))
```

| Type | |
| --- | --- |
| `Sender` | Any sender for one light. |
| `Host` | The address of a light. |
| `Frame` | [A frame](frames.md). |
| `ColorOrder`, `WhiteMode` | [The order of the colors, and the white LEDs](colors.md). No white is `None`. |
| `PacketType` | The `packet_type` of [`UDPRealtimeSender`](protocols/udp_realtime.md). |
| `OSCArguments` | The `arguments` of [`OSCSender`](protocols/osc.md). |
| `LedProfile` | The `led_profile` of [`TwinklySender`](protocols/twinkly.md). |
| `YeelightMethod` | The `method` of [`YeelightSender`](protocols/yeelight.md). |
| `ArtNetLayout`, `E131Layout`, `DmxUsbProLayout`, `Part` | For [lights that share universes](shared_universes.md). |
