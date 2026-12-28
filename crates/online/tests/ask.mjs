// Gives commands to a board in the program of the page: node ask.mjs BOARD.toml "run {\"seconds\": 1}" "findings"
import { pack, unpack } from "../web/parcel.js";
import { program, put_board } from "./common.mjs";

const [board, ...commands] = process.argv.slice(2);
const simulation = new program.Simulation();
const file = put_board(board);
let live = {}, number = 0;
const answers = new Map();
function hear() {
  for (const message of simulation.take()) {
    const { head } = unpack(message);
    if (head.is === "live") live = { ...live, ...head };
    if (head.is === "answer") answers.set(head.number, head.error ? { error: head.error } : head.result);
  }
}
async function ask(command, given = {}) {
  simulation.order(pack({ ask: ++number, command, arguments: given }));
  while (hear(), !answers.has(number)) {
    const wait = simulation.turn(20);
    if (wait) await new Promise(resolve => setTimeout(resolve, wait));
  }
  return answers.get(number);
}
for (const command of [`load ${JSON.stringify({ board: file, temporary: true })}`, ...commands]) {
  const [, name, given] = /^([a-z ]+?)\s*(\{.*)?$/.exec(command);
  if (name === "live") console.log(JSON.stringify(live[given ? JSON.parse(given).key : "describe"]).slice(0, 4000));
  else console.log(`${name}: ${JSON.stringify(await ask(name, given && JSON.parse(given))).slice(0, 1500)}`);
}
