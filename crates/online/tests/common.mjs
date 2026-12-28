// The program of the page in node, for tests without a browser: $ONLINE_NODE is the folder made by `wasm-bindgen --target nodejs`.
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { createRequire } from "node:module";

const place = process.env.ONLINE_NODE ?? new URL("../../../target/online-node", import.meta.url).pathname;
export const program = createRequire(import.meta.url)(path.resolve(place, "online.js"));

const home = os.homedir();
/** `~` is /home there; anything else keeps its path. */
export const there = file => file.startsWith(home + "/") ? "/home" + file.slice(home.length) : file;

const put = file => program.put_file(there(file), fs.readFileSync(file));
function put_all(folder, wanted) {
  for (const item of fs.readdirSync(folder, { withFileTypes: true, recursive: true }))
    if (item.isFile() && wanted.test(item.name)) put(path.join(item.parentPath, item.name));
}
/** Puts a board.toml and what it names into the memory of the program. Returns its path there. */
export function put_board(board) {
  const file = path.resolve(board);
  put(file);
  for (const [, named] of fs.readFileSync(file, "utf8").matchAll(/"((?:~\/|\.{0,2}\/)[^"]+|[^"\s]+\.\w+)"/g)) {
    const full = named.startsWith("~") ? home + named.slice(1) : path.resolve(path.dirname(file), named);
    if (!fs.existsSync(full)) continue;
    if (full.endsWith("board.toml")) { // `extends`: another board with files of its own
      put_board(full);
      continue;
    }
    // a sheet can lie anywhere in a project that was fetched
    const top = /^.*\/\.ref\/boards\/[^/]+/.exec(full)?.[0] ?? path.dirname(full);
    if (/\.kicad_\w+$/.test(full)) put_all(top, /\.kicad_(sch|pcb|pro|dru|wks)$/);
    else if (fs.statSync(full).isFile()) put_all(path.dirname(full), /\.(bin|hex|elf|uf2|bit|csv|img|wav|toml)$/);
  }
  return there(file);
}
