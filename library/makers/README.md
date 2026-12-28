# Makers

One file for each manufacturer: what it says it can make, as numbers, each with the page it comes from. `boardsim review BOARD --maker NAME`
checks a board against it. Files of your own go into `makers/` in your library folder (`~/.config/boardsim/library/makers/NAME.toml`).

Lengths are in millimetres, copper weights in ounces (1 oz = 35 µm).

```toml
name = "Example"

[[page]]                       # where the numbers come from
id = "board"
title = "Capabilities"
url = "https://..."
read = "2026-12-28"            # the day somebody read it

[[limit]]
of = "track"                   # what, from the list below
when = { layers = "1-2", copper = "<=1" }   # only then; the first limit that fits counts
least = 0.10                   # narrower cannot be made
risky = 0.09                   # optional: down to here it is your risk, below it is refused; a fifth below `least` if left out
normal = 0.15                  # narrower costs extra or needs a look by the maker
advised = 0.20                 # narrower is made, but the maker advises more
page = "board"
quote = "0.10 / 0.10 mm"       # the words of the page
note = "..."                   # one sentence for the user
beyond = "asks"                # what the maker does with a board beyond `least` or `most`; "refused" if left out
beyond_page = "help"           # optional: the page where he says so, and his words
beyond_quote = "..."
```

`most` and `normal_most` are the same for upper limits, `one_of` lists the only values offered.

"Do not order it like this" is only for what is refused or will not work, so ask of every limit what the maker does with a board that breaks it:

| `beyond` | What the maker does | The review calls it |
|---|---|---|
| `refused` | does not make it, or what comes out does not work: a gap that closes when it is etched, a drill he does not have | serious; between `risky` and `least` worth changing |
| `asks` | looks at the board, asks, or changes it by himself: narrow rings, narrow slots, holes close to each other | worth changing; with `risky`, serious below that |
| `poor` | makes it, but not well: print that cannot be read, no mask between pads | minor |
| `order` | makes what the order says, not what the board file says: thickness, weight of the copper | minor; serious only if nothing as thick is offered |

A drawing that misses a limit by less than drills and etching vary by counts as being at the limit. What lies within one footprint, like the peg of a USB socket, was
chosen by whoever made the part, and boards with it are made: that is a remark, not a reason to change the board.

`when` knows `layers`, `copper` (weight of that layer), `side` (`inner`, `outer`), `thickness` (of the board) and `drill`. Values are `"2"`, `"1-2"`, `">=4"`,
`"<0.3"`.

| `of` | What is measured |
|---|---|
| `layers`, `thickness`, `thickness_for_layers`, `copper_outer`, `copper_inner` | number of copper layers, thickness of the board, copper weights |
| `board_side_short`, `board_side_long` | sides of the box around the outline |
| `track`, `gap` | width of tracks; distance of copper on different nets |
| `smd_gap` | distance of soldered pads on different nets |
| `edge`, `edge_scored` | copper to a milled edge, copper to a scored one |
| `drill`, `drill_bare`, `via` | plated and bare holes; diameter of the via's copper |
| `hole_ratio` | thickness of the board over its narrowest plated hole |
| `ring_via`, `ring_pad`, `ring_bare` | copper left around a hole, on one side |
| `slot_plated`, `slot_bare`, `slot_ratio` | width of slots, and length over width |
| `holes_via`, `holes_pad`, `holes_per_m2` | wall to wall between holes; how many there are |
| `hole_copper_via`, `hole_copper_pad`, `hole_copper_bare` | wall of a hole to copper of another net |
| `castellated_drill`, `castellated_gap` | half holes at the edge |
| `mask_web`, `mask_track` | mask between two openings; opening to copper of another net |
| `silk_line`, `silk_height`, `silk_pad` | print: line width, height of letters, distance to pads |
| `bga_pad` | diameter of the pads of ball grids |

`[[process]]` lists special work (`via_in_pad`, `blind_vias`, `castellated`, `plated_edge`, `impedance`) with `cost = "none"`, `"extra"` or `"no"`. `[[assembly]]` has the
services that solder the parts, the cheapest first; `[spacing]` the distances between kinds of parts; `[fiducial]` the marks for the machines; `[[stackup]]` the layer
structures offered, the usual one of each kind first.
