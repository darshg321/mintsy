title: Physics
about: The commands for the copper of a board: edges, spectrum, discharges, outside fields, and the comparison with ideal wires.
---
If a board has a layout, its copper takes part in the simulation: edges take time, ring and couple into their neighbours, and supplies sag. The first time that costs a moment to work out; after that it is kept until the layout changes.

[What is computed, and how well](../physics.html)

## With and without

```
boardsim physics
boardsim physics ideal
boardsim physics real
```

says whether the copper takes part, or changes it and switches the board on again. In a board file it is `physics = "ideal"` under `[board]`.

```
boardsim compare
```

runs the board afresh twice, with ideal wires and with its copper, and shows what goes wrong in only one of them. That is the quickest way to find out whether a layout has a problem.

## One edge

```
boardsim edge /SCK
```

How an edge of this net arrives at each pin, and what the wires beside it get. `sees` lists the changes that an input takes for real: one is right, three mean that the edge has counted twice. `--way down` is the falling edge, `--volts` gives the waveform.

## What the board radiates

```
boardsim spectrum
```

counts the edges for 200 ms and estimates the field at 3 m, wire by wire, against the limits for homes. `between` is the range of the estimate. `--all` gives every wire and the whole spectrum.

## Static electricity

```
boardsim strike J1.A6 --kv 8
```

A discharge into a contact, and where it gets to. A chip that would break goes on working here, with a finding.

## A transmitter beside it

```
boardsim field --volts-per-metre 3 --mhz 900
```

Puts the board into a field; 3 V/m is what equipment for homes has to stand. The answer shows what the wires pick up, and converters see it in what they measure. `0` takes the field away.

## Better figures

Usual values are used for what a datasheet does not say. An entry in the library can say more under `[rules]`: `pin_pf`, `rise_ns`, `setup_ns`, `valid_ns`, `die_nf`, `pin_nh`, `source_nh`, `switching_hz`, `coil_uh`, `cable_m`.
