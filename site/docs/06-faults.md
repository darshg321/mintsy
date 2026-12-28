title: Faults
about: Break something on purpose, a cut pad, a short, a wrong value, a missing part, and see whether the board, the firmware and the findings notice.
---
The design counts as made well. If you want to know what a bad joint or a wrong part does, put it in.

```
boardsim fault "cut U2.1"
boardsim repair
```

The board is switched on again with the fault, and once more without it.

| Fault | What it is |
|---|---|
| `cut U2.1` | the pad is not soldered |
| `short /SCL GND` | two nets touch |
| `swap U2.13 U2.14` | two pads have each other's wires |
| `value R23 10k` | another value was mounted |
| `remove R19` | the part is missing |
| `move ESC1.M1 J2.4` | a wire of something plugged in goes elsewhere |

## Trying a repair

Faults work in the other direction too. If two lines are crossed on your board, `swap` crosses them back, and you see whether the rest works before you change the layout.

## In a test

```
boardsim test my-board --seconds 5 --faults "remove R19"
```

runs the board, judges it, and ends with 1 if something is wrong.
