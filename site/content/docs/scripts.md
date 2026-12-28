+++
title = "BACnet in scripts: JSON"
description = "Read BACnet from shell scripts: one JSON object per line, distinct exit statuses, and CSV with jq."
weight = 5

[extra]
group = "At the device"
terms = "json jq exit status automation shell csv"
+++

With `--json`, every command prints one JSON object per line. Messages go to standard error.

```sh
bacnet-kit --json read 192.0.2.10 ai:1
```

```json
{"object":"analog-input:1","object_name":"Supply temperature","state":null,"status":[],"type":"real","units":"degrees-celsius","value":21.5}
```

A refused item has `error` instead of `value`. Take the values of all points into a spreadsheet:

```sh
bacnet-kit --json inspect 192.0.2.10 --values |
  jq -r 'select(.object) | [.object, .object_name, .value, .units, .error] | @csv'
```

## Exit status

| Status | Meaning |
| --- | --- |
| 0 | Done |
| 1 | A local failure: a file, a socket, a broken frame or credential |
| 2 | The command line is not usable |
| 3 | The device refused at least one item |
| 4 | No answer |
| 5 | A write was sent, but its outcome is unknown. Do not repeat it blindly |

## Time limits

An unanswered read is repeated twice, after two seconds each. Change this with `--timeout` and `--retries`. Writes are never repeated.
