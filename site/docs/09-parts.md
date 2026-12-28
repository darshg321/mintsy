title: Adding a part
about: How to add a part to the library of boardsim: an entry from the symbol, figures from the datasheet with page and quote, a model if nothing alike exists, and the check.
---
Adding a part changes nothing in the program and needs no build of it. Every step is a command.

## Step by step

1. `boardsim parts new U3 my-board` makes the entry from the symbol of `U3`: pads, names, the maker's number, the link of the datasheet. What only the datasheet knows is a `?`.
2. `boardsim parts fetch NAME` gets the datasheet and writes down its hash.
3. Fill in the figures, each with its page and the words that stand there.
4. `boardsim parts check NAME` says what is wrong and what is missing. Repeat until it is good.
5. Load the board. The part is found.

`boardsim parts models` lists what can simulate a part without any code: regulators, logic, transistors, LEDs, connectors and more. Name one with `--model Ldo`. A name that does not exist yet makes a small Rust crate with an example that works and a test. To compile it you need Rust.

Your parts are in `~/.config/boardsim/library`, or in the folder `library` of a project.

## The entry

<x-part name="guide_entry"/>

## The model

<x-part name="guide_model"/>

## The test

<x-part name="guide_test"/>
