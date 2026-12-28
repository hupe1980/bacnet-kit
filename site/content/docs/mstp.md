+++
title = "Decode an MS/TP frame"
description = "Decode a captured BACnet MS/TP frame from an RS-485 line and check its header and data CRC."
weight = 8

[extra]
group = "Network and security"
terms = "MS/TP MSTP serial RS-485 CRC capture wireshark"
+++

The tool does not talk to a serial line. It explains one frame from a capture, starting with `55 FF`:

```sh
bacnet-kit mstp-frame '55 ff 00 01 02 00 00 40'
```

```text
Frame        TOKEN (0)
Source       2
Destination  1
Data octets  0
Wire octets  8
Pad          none
```

Station 2 passes the token to station 1. On the wire the destination comes first.

| Octets | Field |
| --- | --- |
| `55 FF` | Preamble |
| `00` | Frame type: token |
| `01 02` | Destination and source |
| `00 00` | Length of the data |
| `40` | Checksum of the header |

For a binary record, for example the packet bytes of a single frame exported from Wireshark:

```sh
bacnet-kit mstp-frame --raw < frame.bin
```

A whole pcap file does not work, because it has its own headers.

The tool checks both checksums and decodes extended frames. **Data octets** is the decoded length and can differ from the length in the header, which counts the encoded form.

If a checksum is wrong, first make sure that you copied the whole frame. If you did, the line itself is damaged: look at the termination, the polarity and the baud rate.
