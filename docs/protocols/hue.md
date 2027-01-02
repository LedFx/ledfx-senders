# Hue Entertainment

`HueSender` streams to the entertainment area of a Philips Hue bridge. It owns the encrypted
session: DTLS 1.2 with a pre-shared key, and only `TLS_PSK_WITH_AES_128_GCM_SHA256`.

```python
from led_protocols import HueSender

channels = (7, 12)  # the bridge's, in the order of the frame

with HueSender(
    "192.0.2.10",
    channels,
    psk_identity=b"hue-application-id",  # not your program's application key
    client_key=bytes.fromhex("00112233445566778899aabbccddeeff"),
    entertainment_id="12345678-1234-1234-1234-123456789abc",
) as area:
    area.send(bytes([255, 0, 0, 0, 128, 255]))  # channel 7 red, channel 12 blue
```

It is used [like every sender](../senders.md), with the numbers of the channels in place of how many
there are, and [it has a session](../senders.md#lights-with-a-session).

The identity and the key here are made up. `HueSender` does only the stream. The rest your program
does over the bridge's HTTPS interface:

1. Get an application key and a `client_key` from the bridge, once. The client key comes as 32
   hexadecimal digits.
2. Ask for the identity: `GET /auth/v1` with the application key in the header
   `hue-application-key`. The answer has it in the header `hue-application-id`. That one is the
   `psk_identity`. The application key itself is not, nor is a user name.
3. Ask which channels the area has.
4. Start the area before `connect()`: `PUT` with the action `start`. Stop it after `close()`.

Only one program at a time can stream to an area.

| Argument | Default | |
| --- | --- | --- |
| `host` | | The bridge: a numeric IPv4 or IPv6 address as a string, or an address object. Host names are refused, as nothing is looked up. |
| `channel_ids` | | A tuple of 1 to 256 different numbers from 0 to 255. |
| `psk_identity`, `client_key` | | `bytes`. Decode a hexadecimal key first, as above. |
| `entertainment_id` | | The UUID of the area, as text of 36 characters. |
| `port` | 2100 | |
| `sequence` | 0 | The sequence number in every frame, 0 to 255. It stays the same. |
| `send_timeout` | 0.2 | Seconds, more than 0. How long `send` and `service` may wait, see below. |
| `close_timeout` | 0.2 | Seconds, more than 0. |

A message to the bridge has at most 20 channels. An area with more gets several messages for each
frame, one after the other.

Keep the identity and the key out of logs and reports. The sender puts them in no error and no
`repr`.

## The key in memory

The sender has copies of the key, also for the next session, and `close` overwrites them. The
encryption library, [rtc-dtls](https://crates.io/crates/rtc-dtls), frees memory from the handshake
without overwriting it, so a copy can stay in your program's memory until that is used again.

## The session

Making a sender checks its arguments and opens no socket.

- `connect(timeout=5.0)` blocks until the session stands. 0 seconds are never enough for that. Run
  it in a worker thread if your program has an event loop. It does nothing if the session stands.
- `send(frame)` sends one frame, and tries that in any case. `send_timeout` counts from where it has to
  wait: for another thread, or for the system, if that takes no more at the moment. So a computer
  that stands still for a moment loses no frame by it.
- `service()` reads what the bridge has sent, such as the end of the session, and sends the last frame
  again if none went out for 0.032 seconds. That is four fifths of `service_interval`, which is 0.04
  seconds, so a call that comes a little early is not in vain. It does nothing while another
  thread uses the sender, also with `now=True`.
- `close(blackout=False)` ends the session, and also a `connect` or `send` that waits in another
  thread. It takes `close_timeout` at most, and raises nothing if the bridge is gone.

So call `service()` 25 times a second while the picture stands still. After 10 seconds without a
message the bridge ends the session and stops the area. Long before that, a repeat mends what got
lost: neither UDP nor the radio to the lamps sends anything twice. [The maker's
description](https://developers.meethue.com/hue-entertainment/hue-entertainment-api/) (it
needs a free account) advises a steady stream of 50 to 60 messages a second. The bridge passes on at
most 25 a second to the lamps, hence the 0.04 seconds.

## Effects

Since a lamp gets at most 25 colors a second, its light should change less than about 12 times a
second: a faster effect loses some of its steps. The maker asks programs to warn people of
fast flashing light, which can bring on a seizure in people with photosensitive epilepsy.

If the session ends, `send` and `service` raise an `OSError`, and `connected` is `False`. Start the area
again over HTTPS if the bridge has stopped it, and call `connect()` on the same sender. `service()`
then sends the newest frame, so the picture comes back.

Nothing runs in the background, and nothing connects again by itself. That a bridge is silent
doesn't prove that it is gone: `connected` stays `True` until the bridge says goodbye or the system
reports an error.

## Levels

Levels outside 0 to 255 [are clamped](../frames.md#what-becomes-of-a-level).

## Errors

| Error | Meaning |
| --- | --- |
| `ValueError`, `TypeError` | The sender doesn't take the frame or a setting. |
| `RuntimeError` | `connect()` was not called yet, or the sender is closed. |
| `ConnectionError` | The bridge refused the session or has ended it, and the text says why if the bridge did: it doesn't know the `psk_identity`, it could not decrypt with this `client_key`, it has as many sessions as it can, or it ended the session, for example because somebody stopped the area. It is a `ConnectionRefusedError` if nothing listens on the port. |
| `TimeoutError` | The time was not enough. If it comes from `connect`, the area may not be started, or the `client_key` is wrong. |
| other `OSError` | The system could not send. `errno` says why. |

Unless the sender is closed, `connect()` may be called again. After a `TimeoutError` of `send` look
at `connected` first: if `send` only waited for another thread, the session still stands.

## Only the bytes

`led_protocols.encoders.encode_hue(frame, channel_ids, entertainment_id=..., sequence=0)` returns
the HueStream message as `bytes` for a DTLS session of your own. It takes at most 20 channels:
make a message for each 20 of a larger area. The other arguments are those of `HueSender`.

```python
from led_protocols.encoders import encode_hue

message = encode_hue(
    bytes([255, 0, 0]), (7,), entertainment_id="12345678-1234-1234-1234-123456789abc"
)
```

The tests run the sender against a separate DTLS server made with OpenSSL. It was not tried on a
real bridge: which reason a bridge gives for a refusal, and how it takes an area with more than
20 channels, is known only from the description.

## Sources

- Philips Hue's [description of Hue Entertainment](https://developers.meethue.com/hue-entertainment/hue-entertainment-api/),
  as it was in January 2027, behind a free account: the encryption, the message, 20 channels, the 10
  seconds, 25 a second, the identity and the reasons for a refusal.
- [diyHue](https://github.com/diyhue/diyHue/tree/326ec8df7ec7bb5f2988c3a4596f8b796949b8a0/BridgeEmulator/services),
  which takes the place of a bridge for other programs: the
  [simulated bridge](../../tests/reference/hue/SOURCE.md) of the tests.
