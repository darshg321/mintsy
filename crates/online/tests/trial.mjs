// The browser's side of the comparison, in node: node trial.mjs MS BOARD.toml [FILE FOR THE RESULT]. The other side is
// `cargo run -p online --example trial`, and both have to print the same number.
import fs from "node:fs";
import { program, put_board } from "./common.mjs";

const [ms, board, out] = process.argv.slice(2);
new program.Simulation(); // puts the library into its memory
const [sum, ready, took, text] = program.trial(put_board(board), Number(ms));
console.log(`${sum} ready ${Number(ready).toFixed(3)} s, ran ${Number(took).toFixed(3)} s`);
if (out) fs.writeFileSync(out, text);
