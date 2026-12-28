title: MCP
about: Connecting AI agents to boardsim over the Model Context Protocol, how to begin, and all tools with their arguments.
---
`boardsim mcp` is an MCP server on standard input and output.

```
claude mcp add boardsim -- boardsim mcp
```

or in the configuration of any other client:

```
{ "mcpServers": { "boardsim": { "command": "boardsim", "args": ["mcp"] } } }
```

## How to begin

`load` is the first call. Its answer says what is simulated, what the library lacks, what is wrong, and under `next` what the board still needs. A KiCad project that has no boardsim project yet needs a folder: the agent asks its user, or passes `temporary`.

Then `program`, `run`, `findings`, `measure`, `serial_read`, `press`.

- Answers are short. `full` gives everything.
- Errors say what to do instead.
- Times are those of the board. `run` with `seconds` lets time pass; nothing happens between the calls of a paused board.
- A finding says that something is wrong and shows the evidence. The cause is for the agent to find.
- The board that an agent loads can be open in the app at the same time.

## Tools

The names are those of the [commands](commands.html), with `_` for the space.

<x-part name="tools"/>
