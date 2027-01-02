# Several lights in the same universes

Art-Net and sACN send levels in universes of up to 512 channels, and a light uses some of them. Two
senders can't share a universe. Each packet has all channels of its universe, so each
sender would turn the other's lights dark. `SharedArtNetSender` and `SharedE131Sender` are
one sender for several lights, each with channels of its own:

```python
from led_protocols import ArtNetLayout, SharedArtNetSender

with SharedArtNetSender("192.0.2.10", sync=True) as sender:
    spots = sender.add(ArtNetLayout(8, universe_size=512, white_mode="accurate"))
    strip = sender.add(ArtNetLayout(300, universe_size=512, start_channel=33))

    spots.fill(bytes(24))
    strip.fill(bytes(900))
    sender.send()  # one picture, with one packet for each universe

    strip.remove()
```

The layouts have the settings of [`ArtNetSender`](protocols/artnet.md) and
[`E131Sender`](protocols/e131.md) for the channels. In sACN `add` also takes a `priority`:

```python
from led_protocols import E131Layout, SharedE131Sender

with SharedE131Sender.multicast(source_name="example") as sender:
    spots = sender.add(E131Layout(8), priority=120)
    spots.fill(bytes(24))
    sender.send()
```

- `fill` puts a frame into the next picture, and `send` sends that picture. A light without
  a new frame shows its last one, and one that never had a frame shows nothing.
- `service`, `service_interval`, `connect` and `close` work [as with every sender](senders.md).
  `service` repeats the picture that `send` sent last, without a light that was added or filled since.
  Only if that picture could not go out, it sends the next one, with what was filled in since.
  If another sender had some of these universes too, and has ended after your picture went out, call
  [`service(now=True)`](senders.md#after-another-program): its last packets may be dark.
- In sACN `send` [leaves out a picture that doesn't change](protocols/e131.md#how-often), and returns
  `False` then.
- A light writes only into its own channels. `add` raises `ChannelsTaken` if another light
  has some of them. The error has the `universe`, the other light's channels there (`first`
  to `last`, counted from 1) and its `layout`.
- Lights in the same universe can have another size for it: each goes on in the next
  universe at its own. An Art-Net packet is as long as the longest of them needs, and even
  if one light has `even_packet_size`. It stays that long until the last light in the
  universe goes.
- In sACN they need the same priority. Otherwise `add` raises `UniverseSettingsDiffer`.
- `remove` turns only that light dark, at once. The others show their last picture once
  more. If this can't go out, it is logged, and the next `send` or `service` does it.
- A universe without another light goes dark three times, as a packet can get lost and some nodes
  show the last levels for good. In sACN that is at once, and then its stream ends. In Art-Net it is
  at once, and with the next two pictures. After an error these three start again. So go on with
  `send`, or call `service` every `service_interval` for two more seconds, also if no light is left.
  `close` sends the rest.
- Lights come and go while the sender stays: sequence numbers go on, and in sACN
  [the sender's own ID](protocols/e131.md#the-same-sender-tomorrow) too.

## Channels that the program sets itself

A moving head or a smoke machine has channels for more than colors. `add_universe` adds a whole
universe of raw channels to either sender, beside the lights:

```python
from led_protocols import ArtNetLayout, SharedArtNetSender

with SharedArtNetSender("192.0.2.10") as sender:
    strip = sender.add(ArtNetLayout(300))  # universes 0 and 1
    heads = sender.add_universe(2, 16)  # the first 16 channels of universe 2

    strip.fill(bytes(900))
    heads.fill(bytes([127, 127, 0, 255] * 4))  # a level for each channel, from 1 on
    sender.send()
```

Without a number of channels it has all 512. No light can have one of them: that raises
`ChannelsTaken` too.

## The box and the check

Lights share the ports of a [DMX USB Pro](protocols/dmx-usb-pro.md) in the same way.

`led_protocols.sharing` can tell the same without a sender. `check_can_share(layout, other)`
raises `ChannelsTaken`, `channels_in(layout, universe)` gives the channels that a light
has in a universe, and `shared_universes(layout, other)` the universes that both have. They take any
layout, also `RawUniverse(universe, size)` for a whole universe. Their type is `UniverseLayout`.
