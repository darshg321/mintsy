// The simulation has this worker for itself, so that the page never waits for it. Orders and news are messages (parcel.js).
import init, { Simulation } from "./program.js";
import { pack, unpack } from "./parcel.js";
import { Store } from "./store.js";

/** Milliseconds that the board runs between two looks at the orders. */
const TURN = 8;
/** Between two times that files are put into the storage. */
const KEEP_EVERY = 1000;
/** The page has these files too; of all others it only knows that they are there. */
const SHARED = ["/home/.config/", "/home/.local/"];

let simulation, store, timer, kept = 0, saving = Promise.resolve();
const again = new MessageChannel();
/** It is asked for already. Every order makes a turn of its own, and each of those would go on for ever beside the others. */
let goes_on = false;
again.port1.onmessage = () => {
  goes_on = false;
  go();
};

/** Called from inside the program, while it is busy. */
globalThis.boardsim_progress = text => say({ progress: text });

const say = message => postMessage(message);
function send(messages) {
  for (const bytes of messages) postMessage(bytes, [bytes.buffer]);
}
/** What the page has to know about a file. */
function share(message) {
  const { head } = unpack(message);
  const whole = head.is !== "file" || SHARED.some(folder => head.file.startsWith(folder));
  return whole ? message.slice() : pack({ ...head, new: true, pieces: [] });
}
/** A mistake in a model ends the program, unlike in the installed one. The page says so. */
function attempt(does) {
  try {
    return does();
  } catch (error) {
    simulation = undefined;
    say({ crashed: globalThis.boardsim_trouble ?? String(error) });
  }
}

function keep() {
  kept = performance.now();
  const files = attempt(() => simulation.files());
  if (!files?.length) return;
  send(files.map(share));
  if (!store) return;
  saving = saving.then(() => store.keep(files)).catch(error => say({ unsaved: String(error) }));
}

function go() {
  clearTimeout(timer);
  if (!simulation) return;
  const wait = attempt(() => simulation.turn(TURN));
  if (!simulation) return;
  send(simulation.take());
  const aside = simulation.aside();
  if (aside.length) postMessage({ aside }, aside.map(bytes => bytes.buffer));
  for (const gift of simulation.gifts()) {
    say({ gift: { name: gift.name(), purpose: gift.purpose(), bytes: gift.bytes() } });
    gift.free();
  }
  if (performance.now() - kept > KEEP_EVERY || wait === undefined) keep();
  if (wait === undefined) return; // without a board only an order is news
  if (wait >= 1) timer = setTimeout(go, wait);
  else if (!goes_on) {
    goes_on = true;
    again.port2.postMessage(0);
  }
}

/** One order for a worker of its own: it gets the files, answers, and tells what it has written. */
function do_aside(messages) {
  const { ask } = unpack(messages.at(-1)).head;
  const is_answer = message => {
    const { head } = unpack(message);
    return head.is === "answer" && head.number === ask;
  };
  const answer = attempt(() => {
    messages.forEach(message => simulation.order(message));
    for (;;) {
      const answer = simulation.take().find(is_answer);
      if (answer) return answer;
      if (simulation.turn(50) === undefined) return pack({ is: "answer", number: ask, error: "the board does not start" });
    }
  });
  if (!answer) return;
  // of the board that was on for this the page need not know
  send(simulation.files());
  send([answer]);
  say({ done: true });
}

async function start({ program, keep, aside }) {
  await init({ module_or_path: program });
  simulation = new Simulation();
  if (aside) return do_aside(aside);
  if (!keep) return be_ready();
  // without https a browser gives a page no locks, and then nothing says whether another tab writes the same files
  if (!navigator.locks) {
    say({ unsaved: "this page did not come over https, and a browser keeps nothing for such a page. Download what you want to have again" });
    return be_ready();
  }
  try {
    // only one tab of this page at a time writes files
    const is_ours = await new Promise(resolve => {
      const hold = lock => (resolve(!!lock), lock && new Promise(() => {}));
      navigator.locks.request("boardsim-files", { ifAvailable: true }, hold);
    });
    const files = await Store.open();
    const there = await files.all();
    for (const message of there) {
      send([share(message)]);
      simulation.order(message);
    }
    if (is_ours) store = files;
    else say({ unsaved: "BoardSim is open in another tab, which keeps the files" });
  } catch (error) {
    say({ unsaved: String(error) });
  }
  be_ready();
}
function be_ready() {
  say({ ready: true });
  attempt(() => simulation.warm());
}

onmessage = ({ data }) => {
  if (data.program) {
    start(data).catch(error => say({ crashed: String(error) }));
  } else if (data === "keep") {
    if (simulation) keep();
  } else if (data.bring && simulation) {
    const answer = attempt(() => {
      try {
        return { path: simulation.bring(data.name, data.names, data.contents, data.keep) };
      } catch (error) {
        if (typeof error !== "string") throw error;
        return { error };
      }
    });
    if (simulation) keep(); // the page knows the files before it hears where they are
    say({ brought: data.bring, ...answer });
  } else if (simulation) {
    attempt(() => simulation.order(data));
    go();
    // what was changed by hand is seen at once: a setting, a name
    if (simulation) keep();
  }
};
