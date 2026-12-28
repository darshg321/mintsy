title: The app
about: How the window of boardsim is laid out, what the mouse does on the board, and the keys, most of them those of KiCad.
---
The board fills the window and is what you use. Everything else is closed until you want it. If you know KiCad, you know most of the keys.

## On the board

- Point at a pad or a track: net and voltage. Click it to measure or record it. Click again for its part.
- Buttons go down where you press them. Switches move to where you click. Jumpers open and close.
- The plug beside a connector puts its cable in or pulls it out.
- A connector without a plug takes a supply, a display or a module of the library: click it, then "Plug something in", or "Plug something else in" where a cable or a supply is offered already. Contacts that are called alike are joined at once. A supply has a voltage and a limit for its current, like one on a bench.
- A click on the value of a part says another one, like the frequency of a crystal that the schematic does not name. The KiCad files stay as they are. In a terminal it is `boardsim value X1 12MHz`.
- A right click shows what can be done with the thing under the pointer.
- The wheel zooms to the pointer. The middle or right button moves the board, and so do two fingers.

## Keys

| Key | What it does |
|---|---|
| `F5` | run and pause |
| `F8` | the next problem |
| `Home` | the whole board |
| `F` | turn the board over |
| `B` | press the chosen button |
| `H` | keep it down |
| `P` | USB cable in or out |
| `` ` `` | keep the net under the pointer bright, dim the rest |
| `Ctrl+1`, `Ctrl+2`, `Ctrl+3` | board, schematic, both |
| `Ctrl+F` | find a part, net or pin |
| `Ctrl+Shift+P` | find anything that can be done |
| `Ctrl+L` | layers, and colours for nets |
| `Ctrl+Shift+M` | ruler |
| `Ctrl+U` | millimetres or mils |
| `Ctrl+B`, `Ctrl+J`, `Ctrl+Alt+B` | the docks at the left, below, at the right |
| `Ctrl+,` | settings |

Every key can be changed in the settings.

## Looks

The app comes with {{themes}} themes. A theme of your own is a file in `~/.config/boardsim/themes`. Copy one and change its colours:

```
name = "Mine"
dark = true

[colours]
ground = "#15181b"
panel = "#1c2024"
ink = "#d8dcde"
accent = "#5fb0c9"
```

What you leave out is taken from the theme of boardsim. The board can wear its own colours or those of the theme.
