title: Adding a part
about: How to add a part to the library of boardsim: an entry from the symbol, figures from the datasheet with page and quote, a model if nothing alike exists, and the check.
---
Adding a part changes nothing in the program and needs no build of it.

## In the app

Click the part, or open the list of missing parts, and choose "Describe it". Say what behaves like it: the models that know its pins come first. Then its entry opens as text, with the pads filled in. Beside it stand what is wrong, what is still a `?`, the datasheet, and the pins and figures of the model. It is kept while you type. "Use it" switches the board on with it.

The page in the browser does the same. Only a model in Rust needs the installed program.

## By command

1. `boardsim parts new U3 my-board` makes the entry from the symbol of `U3` on the board of the project `my-board`: pads, names, the maker's number, the link of the datasheet. What only the datasheet knows is a `?`.
2. `boardsim parts fetch NAME` gets the datasheet and writes down its hash.
3. Fill in what is a `?`: words, then figures, each with its page and what is printed there. To try a part, `volts = 3.3` without a page is enough, but no `?` may be left.
4. `boardsim parts check NAME` says what is wrong and what is missing. Repeat until it is good.
5. Load the board. The part is found.

`boardsim parts models` lists what can simulate a part without any code: regulators, logic, transistors, LEDs, connectors and more. Name one with `--model Ldo`. A name that does not exist yet makes a small Rust crate with an example that works and a test. To compile it you need Rust.

Your parts are in `~/.config/boardsim/library`, where every board finds them. A project keeps a copy of those that it uses in its folder `library`, so it works on another computer too.

## The entry

<x-part name="guide_entry"/>

## The model

<x-part name="guide_model"/>

## The test

<x-part name="guide_test"/>
