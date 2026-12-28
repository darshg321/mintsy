// The page in a browser, from the first byte to a pressed button: node page.mjs [FOLDER OF THE PAGE] [FOLDER FOR PICTURES]
import assert from "node:assert";
import fs from "node:fs";
import os from "node:os";
import path from "node:path";
import { Browser, serve } from "./browser.mjs";

const folder = process.argv[2] ?? new URL("../../../target/online", import.meta.url).pathname;
const pictures = process.argv[3];
const asked = [];
const site = await serve(folder, asked);
const browser = await Browser.start();
const picture = async name => pictures && (await browser.pause(300), await browser.picture(path.join(pictures, `${name}.png`)));
const about = () => browser.run("boardsim.about()");
/** What the display counts: it changes with every other picture on it. */
const lights = () => browser.run("JSON.stringify(boardsim.about().parts.DS1)");
const seconds = since => ((performance.now() - since) / 1000).toFixed(2);
const step = async (name, does) => {
  const start = performance.now();
  await does();
  console.log(`ok ${name} (${seconds(start)} s)`);
};

try {
  const start = performance.now();
  await step("an example opens from the address", async () => {
    await browser.open(`${site.address}#example=demo`);
    await browser.until("document.getElementById('start')?.hidden");
    console.log(`   window after ${seconds(start)} s`);
    await browser.until("globalThis.boardsim?.about().board");
    console.log(`   board after ${seconds(start)} s`);
    await browser.until("boardsim.about().seconds > 1");
    await picture("1-example");
    const { board, problems, trouble } = await about();
    assert.deepEqual({ board, problems, trouble }, { board: "demo", problems: 0, trouble: null });
  });

  await step("it keeps time", async () => {
    const before = await about(), clock = performance.now();
    await browser.pause(3000);
    const after = await about(), real = (performance.now() - clock) / 1000;
    console.log(`   ${(after.seconds - before.seconds).toFixed(2)} s of the board in ${real.toFixed(2)} s, speed ${after.ratio.toFixed(2)}`);
    assert(after.seconds > before.seconds);
  });

  await step("a button is found by its name and pressed with the mouse", async () => {
    await browser.key("p", { code: "KeyP", modifiers: 2 });
    await browser.pause(700);
    await browser.type("SW1");
    await browser.pause(200);
    await picture("2-find");
    await browser.key("Enter", { number: 13 });
    await browser.pause(400);
    const before = await lights();
    // where SW1 is in a window of 1280 x 800, once its details are open at the right
    // press and release come at once: it is a click all the same, however long the picture takes
    await browser.click(528, 609, 0);
    await browser.pause(1500);
    assert.notEqual(await lights(), before, "the display shows the same as before");
    await picture("3-chosen");
  });

  await step("the project can be downloaded and opened again", async () => {
    const download = async () => {
      await browser.key("p", { code: "KeyP", modifiers: 2 | 8 });
      await browser.pause(700);
      await browser.type("Download");
      await browser.pause(300);
      await browser.key("Enter", { number: 13 });
    };
    await download();
    const file = path.join(browser.downloads, "demo.zip");
    for (let i = 0; i < 100 && !fs.existsSync(file); i++) await browser.pause(50);
    const packed = fs.readFileSync(file);
    assert(packed.length > 10_000, `${packed.length}`);
    fs.copyFileSync(file, "/tmp/boardsim-online-demo.zip");
    await browser.drop(["/tmp/boardsim-online-demo.zip"]);
    await browser.until("boardsim.about().board === 'demo 2' || boardsim.about().project?.includes('boardsim-online-demo')", 20);
    await picture("4-again");
  });

  await step("a KiCad project is dropped as a folder, and then the program for it", async () => {
    const boards = new URL("../../../boards/demo/", import.meta.url).pathname;
    await browser.key("b", { code: "KeyB", modifiers: 2 | 1 });
    await browser.drop([`${boards}hardware`]);
    await browser.until("boardsim.about().project === '/home/projects/Demo'", 20);
    assert.equal((await about()).parts.DS1.state.on, false, "there is no program yet");
    await browser.pause(1000);
    await browser.drop([`${boards}build/demo.elf`]);
    await browser.pause(1500);
    await picture("5-program");
    for (let press = 0; press < 3 && !(await about()).parts.DS1.state.on; press++) {
      // "Load" beside the path of the program, with the list of programs open below
      await browser.click(885, 641, 200);
      await browser.pause(3000);
    }
    assert.equal((await about()).parts.DS1.state.on, true, "the program does not run");
    await picture("6-runs");
  });

  await step("a part that the library lacks is described in the page", async () => {
    // the demo with a regulator that nobody knows
    const own = fs.mkdtempSync(path.join(os.tmpdir(), "boardsim-lamp-"));
    const hardware = new URL("../../../boards/demo/hardware", import.meta.url).pathname;
    fs.cpSync(hardware, path.join(own, "Lamp"), { recursive: true });
    for (const kind of ["kicad_sch", "kicad_pcb"]) {
      const file = path.join(own, "Lamp", `Demo.${kind}`);
      const text = fs.readFileSync(file, "utf8").replaceAll("AP2112K-3.3", "XQ9200").replaceAll("Regulator_Linear:", "Mystery:");
      fs.writeFileSync(file, text);
    }
    await browser.drop([path.join(own, "Lamp")]);
    await browser.until("boardsim.about().parts.U4?.model === 'Unmodelled'", 20);
    fs.rmSync(own, { recursive: true });
    await browser.pause(1000);
    await browser.key("p", { code: "KeyP", modifiers: 2 });
    await browser.pause(700);
    await browser.type("U4");
    await browser.pause(300);
    await browser.key("Enter", { number: 13 });
    await browser.pause(1000);
    await browser.click(956, 114); // "Describe it"
    await browser.pause(2000);
    await picture("7-models");
    await browser.click(640, 197); // the first: a voltage regulator
    await browser.pause(3000);
    await picture("8-entry");
    await browser.click(300, 300); // into the text
    await browser.pause(300);
    await browser.key("a", { code: "KeyA", modifiers: 2 });
    await browser.pause(300);
    const entry = `name = "XQ9200"\ndescription = "Regulator"\nstatus = "assumed"\nmodel = "Ldo"\n[rules]\nvolts = 3.3\ndropout = 0.25\nvin_min = 2.5\nvin_max = 6.0
[[package]]\nfootprint = ["*SOT-23-5*"]\n[package.pads]\n1 = "IN"\n2 = "GND"\n3 = "EN"\n4 = "NC"\n5 = "OUT"\n[[match]]\nwhen = [{ id = ["XQ9200*"] }]\n`;
    await browser.run(`{
      const data = new DataTransfer();
      data.setData("text", ${JSON.stringify(entry)});
      document.activeElement.dispatchEvent(new ClipboardEvent("paste", { clipboardData: data, bubbles: true }));
    }`);
    await browser.pause(3000);
    await picture("9-described");
    await browser.click(960, 88); // "Use it for U4"
    await browser.until("boardsim.about().parts.U4?.model === 'Ldo'", 20);
    await browser.pause(1000);
    await picture("10-used");
  });

  await step("a review is made while the board goes on", async () => {
    await browser.key("p", { code: "KeyP", modifiers: 2 | 8 });
    await browser.pause(700);
    await browser.type("review");
    await browser.pause(300);
    await browser.key("Enter", { number: 13 });
    const before = (await about()).seconds;
    await browser.pause(3000);
    assert((await about()).seconds > before + 1, "the board stands still");
    await browser.pause(9000);
    await picture("7-review");
  });

  if (fs.existsSync(path.join(folder, "examples/pico.zip"))) await step("Python is typed into a board", async () => {
    await browser.open(`${site.address}?python#pico`);
    await browser.until("globalThis.boardsim?.about().board === 'pico'", 40);
    await browser.until("boardsim.about().parts.DS1.state.lit_pixels > 1000", 60);
    const before = await lights();
    // the line at the bottom, which the example has open
    await browser.click(600, 724);
    await browser.pause(700);
    await browser.type('say("I am a Pico")');
    await browser.key("Enter", { number: 13 });
    await browser.until(`JSON.stringify(boardsim.about().parts.DS1) !== ${JSON.stringify(before)}`, 40);
    await picture("9-python");
  });

  await step("projects are there after the page was loaded again", async () => {
    await browser.pause(1500);
    await browser.open(site.address + "?again");
    await browser.until("document.getElementById('start')?.hidden && globalThis.boardsim");
    await browser.pause(1000);
    await picture("8-projects");
  });

  await step("nobody else was asked for anything", async () => {
    const foreign = browser.console.filter(line => /ERR_|Failed to load|blocked/.test(line));
    assert.deepEqual(foreign, []);
    console.log(`   ${new Set(asked).size} files: ${[...new Set(asked)].map(name => name.replace("/sub/", "") || "index").join(" ")}`);
  });
} catch (error) {
  await picture("failed");
  console.log(`FAILED ${error.stack}`);
  process.exitCode = 1;
} finally {
  if (browser.console.length) console.log(`the console says:\n${browser.console.slice(0, 40).join("\n")}`);
  await browser.close();
  site.close();
}
