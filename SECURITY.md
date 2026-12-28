# Security policy

## Reporting

Report a vulnerability privately through
[GitHub security advisories](https://github.com/hupe1980/bacnet-kit/security/advisories/new),
not in a public issue. Include the frame (hex) and the command or code that
received it, if you can.

Until 1.0, only the latest release receives fixes.

## What counts

bacnet-kit reads datagrams from anyone who can reach the socket. On any input,
each of these is a security bug:

- a panic, an endless loop, or memory that grows without a limit
- a reply accepted for a different request, device or property
- a command carried out without the application's consent, or a write sent twice
- device text that reaches a terminal with its control characters intact
- a private key, or part of one, in an error message

## What BACnet does not protect

**BACnet/IP and MS/TP have no authentication and no encryption.** Anyone on
the network can read and command a device and can forge an answer. The kit
matches replies to requests, which stops accidents, not an attacker who sees
the traffic. Keep these networks separate, and reach them through a VPN.

The address given to the responder's `allow` function is only what the
datagram says. Use it for logs and for coarse limits, not as proof.

BACnet/SC authenticates both ends with certificates of the site. `sc-read`
accepts TLS 1.3 only and checks the hub against the issuers that you name. It
does not check the host name, because the standard does not require one in the
certificate: every certificate from these issuers can act as the hub. Issue
them for this purpose only.
