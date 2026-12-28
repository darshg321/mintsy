title: Review
about: How to have a layout reviewed for JLCPCB, PCBWay or another maker, in the app, in the terminal or as a page to send.
---
```
boardsim review my-board --maker jlcpcb
```

In the app it is the tab "Review" in the dock below. Each remark has its places on the board.

## What an answer says

- **decision**: whether the board can be ordered from this maker, with which risks or extra cost, or that not enough is known to say so
- **remarks**, worst first: what was found, the number, the limit or the reason, and the places
- **not here**: advice that is often given and does not matter on this board, with the reason
- **fine**: what was looked at and is good
- **not judged**: what the review could not know, for example because the file has no stackup
- **unknown currents**: parts whose datasheet or entry does not say what they draw, with the current that the copper to them can carry

## Currents that you know

```
boardsim review my-board --amps U2=4 --amps U2:/5V=300mA
```

says what a part takes, in all or at one of its supplies. A whole net is `--amps /5V=2`. In the app there is a field for each of them in the review. The project keeps it, and `--amps U2=` forgets it.

## Only some of it

```
boardsim review my-board --area supplies --area radiation
```

Then there is no verdict on the board, only on these. The areas are supplies, heat, signals, radiation, radio, crystals, analog, protection, voltage, mechanics, test, assembly and making.

## Another maker

`boardsim makers` lists those that are known. Your own is a file `~/.config/boardsim/library/makers/NAME.toml`:

```
name = "My shop"

[[page]]
id = "board"
title = "Capabilities"
url = "https://example.com/capabilities"
read = "2026-12-28"

[[limit]]
of = "track"
when = { layers = "1-2", copper = "<=1" }
least = 0.10
normal = 0.15
page = "board"
quote = "0.10 / 0.10 mm"
```

Below `least` the board cannot be made, below `normal` it costs extra. Lengths are in millimetres, copper in ounces.

## As a page

```
boardsim review my-board --report review.html
```
