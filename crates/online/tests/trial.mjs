// The browser's side of the comparison, in node: node trial.mjs MS BOARD.toml [FILE FOR THE RESULT]. The other side is
// `cargo run -p online --example trial`, and both have to print the same number.
import fs from "node:fs";
import { program, put_board } from "./common.mjs";

const [ms, board, out] = process.argv.slice(2);
new program.Simulation(); // puts the library into its memory
/** Seconds that this thread has worked: other programs disturb that less than time on the wall. */
const worked = () => Number(fs.readFileSync("/proc/thread-self/schedstat", "utf8").split(" ")[0]) / 1e9;
const file = put_board(board);
program.trial(file, 200); // the browser compiles it once more, for speed, while it runs
/** A run of this length: what came out, and the work for it with that for getting ready. */
const cost = ms => {
  const before = worked(), result = program.trial(file, ms);
  return [worked() - before, result];
};
const [ready] = cost(0), [all, [sum, , , text]] = cost(Number(ms));
console.log(`${sum} ready ${ready.toFixed(3)} s, ran ${(all - ready).toFixed(3)} s`);
if (out) fs.writeFileSync(out, text);
