//! The table of commands as tools for AI agents: Model Context Protocol over standard input and output, one JSON-RPC message
//! per line.
use control::Desk;
use control::commands::all;
use serde_json::{Value, json};
use std::io::{BufRead, Write};
use std::sync::Arc;

const VERSIONS: [&str; 3] = ["2025-06-18", "2025-03-26", "2024-11-05"];

const INSTRUCTIONS: &str = "\
Runs KiCad boards with their real firmware, without the hardware. The board is taken as fabricated correctly.
Start with `load`: it takes a KiCad project or a board.toml, switches the board on and says which parts are simulated, which the \
library lacks, and what is wrong. A bare project has a cable in its USB socket and a battery at its battery connector: `controls` shows what else fits, `plug` puts \
it in, and `program` gives the processors their programs.
Then let time pass with `run`, look with `state`, `findings`, `part`, `measure`, `capture` and `scope`, talk to it with \
`serial_read` and `serial_write`, and change its surroundings with `settings` and `set`. Times are simulated seconds.
A part that the library lacks does nothing: `parts_search` finds something alike, `parts_new` makes an entry from its symbol and, for \
a part that needs behaviour of its own, a small crate with a working example and a test. Fill in what it marks with a question mark, \
from the datasheet that `parts_fetch` gets, until `parts_check` has nothing left, then `reset` the board. `parts_guide` is a short reference for all of that.
A finding says that something is wrong with a part or net, and shows the evidence. Finding the cause is up to you: measure.";

/// Answers until the client closes the input.
pub fn serve(desk: &Arc<Desk>, input: impl BufRead, mut output: impl Write) -> std::io::Result<()> {
    for line in input.lines() {
        let line = line?;
        if line.trim().is_empty() {
            continue;
        }
        let reply = match serde_json::from_str::<Value>(&line) {
            Ok(message) => reply(desk, &message),
            Err(error) => Some(failure(&Value::Null, -32700, &format!("not JSON: {error}"))),
        };
        if let Some(reply) = reply {
            writeln!(output, "{reply}")?;
            output.flush()?;
        }
    }
    Ok(())
}

fn failure(id: &Value, code: i32, message: &str) -> Value {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } })
}

/// `None` for a notification, which gets no answer.
fn reply(desk: &Arc<Desk>, message: &Value) -> Option<Value> {
    let id = message.get("id")?;
    let params = &message["params"];
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let wanted = params["protocolVersion"].as_str().unwrap_or_default();
            let version = VERSIONS.into_iter().find(|version| *version == wanted).unwrap_or(VERSIONS[0]);
            json!({
                "protocolVersion": version, "capabilities": { "tools": {} }, "instructions": INSTRUCTIONS,
                "serverInfo": { "name": "boardsim", "version": env!("CARGO_PKG_VERSION") },
            })
        }
        "ping" => json!({}),
        "tools/list" => {
            let tool = |command: &control::Command| json!({ "name": command.word(), "description": command.about, "inputSchema": command.schema() });
            json!({ "tools": all().iter().map(tool).collect::<Vec<_>>() })
        }
        "tools/call" => {
            let given = params["arguments"].as_object().cloned().unwrap_or_default();
            called(desk.call(params["name"].as_str().unwrap_or_default(), given))
        }
        other => return Some(failure(id, -32601, &format!("no method {other}"))),
    };
    Some(json!({ "jsonrpc": "2.0", "id": id, "result": result }))
}

/// A mistake is a result too: the agent reads it and tries again.
fn called(result: Result<Value, String>) -> Value {
    let text = |text: String| json!({ "type": "text", "text": text });
    match result {
        Ok(mut value) => {
            let mut take = |key: &str| value.as_object_mut().and_then(|map| map.remove(key));
            let (picture, recording) = (take("png_base64"), take("wav_base64"));
            let mut content = vec![text(value.to_string())];
            content.extend(picture.map(|data| json!({ "type": "image", "data": data, "mimeType": "image/png" })));
            content.extend(recording.map(|data| json!({ "type": "audio", "data": data, "mimeType": "audio/wav" })));
            json!({ "content": content, "isError": false })
        }
        Err(error) => json!({ "content": [text(error)], "isError": true }),
    }
}
