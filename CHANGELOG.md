# Changelog

## 0.2.0 · 2026-12-28

A redesign. Commands, output and the Rust API are different from 0.1, and nothing old remains.

### Added

- `discover` finds devices by broadcast on every interface, across routers, or through a broadcast manager. Every command accepts a device instance as its target.
- `write` commands a point on a real device, reads it back and reports the slot and the effective value.
- `trend`, `alarms` and `file` read trend logs, active alarms and files.
- `--json` for every command, and distinct exit statuses.
- The responder serves the application's own analog, binary and multi-state points, with names, units, state texts and status.
- Results against six independent implementations on the [status page](https://hupe1980.github.io/bacnet-kit/docs/status/), and a security policy.

### Changed

- `read` takes any number of points and properties, and shows name, value, unit and status together. It replaces `batch`.
- `watch` works with every point type, not only Analog Input.
- An unanswered read is repeated. A write is never repeated, and a missing acknowledgement is reported as an unknown outcome.
- The Secure Connect client is blocking. The kit no longer depends on Tokio, and the `sc-node` build has 46 fewer packages.

### Removed

- `batch`, `batch-demo`, `command-demo`, `foreign` and `pics`.

### Fixed

- `serde_json` is updated past three security advisories.

## 0.1.0 · 2026-11-24

First commissioning release.

- Read and watch BACnet/IP points, inspect device inventories, batch up to 32 property references, and read routed stations. Register with a BBMD to receive forwarded device announcements.
- Check staged BACnet/SC credentials offline and read a property through a primary or failover hub.
- Exercise supervised priority writes on the loopback simulator and export its capability worksheet.
- Inspect captured MS/TP frames and embed the reference responder without a global allocator.

## 0.0.1

Reserved the crate name and exposed the default BACnet/IP UDP port.
