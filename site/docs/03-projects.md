title: Projects
about: Every board has a project: one folder that you choose, where programs, memories, settings, faults and recordings are kept by themselves.
---
Every board is a project: one folder with everything about its simulation. You decide where it is. boardsim never makes one without asking.

```
my-board/
  board.toml        the KiCad project it comes from, programs, plugs
  programs/         the firmware that was loaded, with where it came from and when
  library/          every part it uses that did not come with boardsim
  memory/           contents of flash chips, EEPROMs and cards after the last run
  state.toml        switches, plugs, surroundings of sensors, faults, speed
  recordings/       signals, screens, sound, serial logs
  runs/             a short note about each run
  view.toml         what was open in the app
```

## What is remembered

What a real board would remember without power: memories and the positions of switches. Not the RAM. Saving happens by itself.

`boardsim reset --as-new` gives you the board as it comes from the factory.

## Handling them

```
boardsim projects
boardsim project new ~/kicad/my-board ~/sim/my-board
boardsim project copy my-board ~/sim/my-board-2
boardsim project delete my-board
```

Deleted ones go to the trash. A project folder is complete: copied to another computer or put into git, it works there.

Parts of your own that the board uses are copied into its `library/`, those with a model in Rust too, ready to run. Only for another version of boardsim they have to be compiled again, which takes Rust. While you go on working on them in your library, the copies follow. A copy that you change in the project stays as it is.

The KiCad project stays where it is and is read again when it changes. If it is gone, boardsim opens the copy of its last netlist and drawing, and says so.

## Without a project

`boardsim run BOARD --temporary` runs a board and keeps nothing. `boardsim check BOARD` looks at it without switching it on, and needs no project either.
