title: In the browser
about: The online version of boardsim: the same app, computed in your browser. How to bring a board, keep its project and take it home.
---
The [online version](@/{{try}}) is the same app, computed by your browser. Nothing has to be installed, and nothing that you open is sent anywhere: it asks no server for anything but itself.

## Bring a board

Drop the folder of a KiCad project on the page, or open the example. Add `#example=demo` to the address to go straight to the demo board.

Programs come from a file on your computer, as in the installed app.

A part that the library does not have can be described in the page, as in the app: with a model that is there, and the figures from its datasheet. It is in the project when you download that.

## Where projects are

In the storage of your browser, on this computer. If you clear the data of the site, they are gone. Download a project from the menu to keep it: you get a zip file. Unpacked, the installed app opens it as it is, and dropped on the page it is a project there again.

## What it needs

A browser with WebGL 2, which means every one of the last years on a computer whose graphics work. Without a graphics chip it still draws, but slowly. It was tested in Chrome; Firefox and Safari were not tried from beginning to end.

A page that did not come over https keeps nothing. The page says so.

## What it cannot do

- plug the board into your computer, so that other programs find it
- run your tools with `exec`, or serve AI agents over MCP
- compile models that you have written yourself in Rust

It is slower than the installed app. If a model fails, the whole simulation ends and not only that part. The page says so, and the projects are kept.
