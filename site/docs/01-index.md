title: Start
about: From a KiCad project to a board that runs, in a few minutes: open it, choose a folder for its project, give it a program, press and measure.
---
You need a KiCad project of version 7 or later. Its firmware is welcome, but a board without a program is worth switching on as well.

## Open a board

Start boardsim and drop the folder of the KiCad project on the window. Or, in a terminal:

```
boardsim open ~/my-board
```

The first time it asks for a folder. Everything about the simulation of this board is kept there: programs, contents of its memories, what is plugged in, recordings. The KiCad files are only read. If you just want to look, choose to save nothing.

A USB socket that BoardSim can tell by its name or its pins has a cable in it from the start, and a battery connector has a battery. Beside the jack of a board that needs a supply of its own stands one, to be plugged in with a click. Other things go in by a click on the connector itself. If nothing feeds a board, a line over it says so.

## See what it says

The first thing to look at is the lower left corner: the number of problems. `F8` goes from one to the next.

Then see which parts are simulated, which only roughly, and which are not in the library yet:

```
boardsim parts missing ~/my-board
```

The board runs without them, but what they would do does not happen. [Describe one yourself](parts.html), or go on without it.

## Give it a program

Open the programs in the dock below and choose the file for each processor, or:

```
boardsim program U1 firmware.bin
```

`U1` is the name of the processor on the board. The board is switched on again with the new program. When you build the program again, boardsim tells you that there is a newer one.

## Press, plug, measure

- Press a button on the board with the mouse. Shift and a click keeps it down.
- Point at a pad: its net and voltage. Click it to record it.
- `Ctrl+2` shows the schematic with the voltages at the nets, `Ctrl+3` both side by side.
- `Ctrl+Shift+P` finds everything that can be done.

## Go on

- [The app and its keys](app.html)
- [Let other programs use the board over USB](usb.html)
- [Say what is plugged in and how](board-file.html)
- [Add a part that is missing](parts.html)
