// The browser's side of the comparison, in node: node trial.mjs MS BOARD.toml [FILE FOR THE RESULT]
// Expects the program made by `wasm-bindgen --target nodejs` in the folder $ONLINE_NODE.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createRequire } from "node:module";

const [ms, board, out] = process.argv.slice(2);
const program = createRequire(import.meta.url)(path.resolve(process.env.ONLINE_NODE, "online.js"));
const home = os.homedir();
// ~ is /home there; anything else keeps its path
const there = file => file.startsWith(home + "/") ? "/home" + file.slice(home.length) : file;
const put = file => program.put_file(there(file), fs.readFileSync(file));
const put_all = (folder, wanted) => {
  for (const item of fs.readdirSync(folder, { withFileTypes: true, recursive: true }))
    if (item.isFile() && wanted.test(item.name)) put(path.join(item.parentPath, item.name));
};
new program.Simulation(); // puts the library into its memory
const file = path.resolve(board);
put(file);
for (const [, named] of fs.readFileSync(file, "utf8").matchAll(/"((?:~\/|\.{0,2}\/)[^"]+|[^"\s]+\.\w+)"/g)) {
  const full = named.startsWith("~") ? home + named.slice(1) : path.resolve(path.dirname(file), named);
  if (!fs.existsSync(full)) continue;
  if (/\.kicad_\w+$/.test(full)) put_all(path.dirname(full), /\.kicad_(sch|pcb|pro|dru|wks)$/);
  else if (fs.statSync(full).isFile()) put_all(path.dirname(full), /\.(bin|hex|elf|uf2|bit|csv|img|wav|toml)$/);
}
const [sum, ready, took, text] = program.trial(there(file), Number(ms));
console.log(`${sum} ready ${Number(ready).toFixed(3)} s, ran ${Number(took).toFixed(3)} s`);
if (out) fs.writeFileSync(out, text);
