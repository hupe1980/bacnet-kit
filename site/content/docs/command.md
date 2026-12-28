+++
title = "Write a BACnet point"
description = "Command a BACnet point at a priority, see which value is effective, and release the priority slot with null."
weight = 2
aliases = ["docs/commands"]

[extra]
group = "At the device"
terms = "write priority null relinquish setpoint override slot"
+++

A commandable BACnet point has 16 priority slots. The lowest number that holds a value wins. A manual operator uses 8, and the control program usually writes at a higher number. When you are done, release your slot: a forgotten command keeps the program out of control.

```sh
bacnet-kit write 192.0.2.10 av:1 23.5 --priority 8
```

```text
analog-value:1
Acknowledged  yes
Priority 8    23.5
Effective     23.5
```

The tool reads the point again after each command. **Effective** is what the device now uses. If another slot with a lower number is set, your value is stored but not effective, and the output says so.

Release the slot with `null`:

```sh
bacnet-kit write 192.0.2.10 av:1 null --priority 8
```

```text
analog-value:1
Acknowledged  yes
Priority 8    released
Effective     21
```

To see all slots, read `av:1/priority-array`.

## Which value to write

The tool reads the current value to learn the data type. Then `23.5` becomes a number, and `active` and `inactive` work for binary points. If the current value does not tell the type, name it with `--type`.

Properties without priorities work too:

```sh
bacnet-kit write 192.0.2.10 av:1/description "Zone 4, east"
```

## What the tool refuses

- **No priority.** A write without a priority lands in slot 16, usually by accident. For a point with priorities you have to choose one.
- **Priority 6.** The device needs it for minimum on and off times.

## If no answer arrives

The tool never sends a write twice. After the time limit it reads the point, shows what it finds, and exits with status 5. The device may have carried out the command: only the acknowledgement may be lost. Check the point before you write again.
