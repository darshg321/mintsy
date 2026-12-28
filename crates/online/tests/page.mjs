// The page in a browser, from the first byte to a pressed button: node page.mjs [FOLDER OF THE PAGE] [FOLDER FOR PICTURES]
import assert from "node:assert";
import fs from "node:fs";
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
    await browser.click(528, 609, 300);
    await browser.until(`JSON.stringify(boardsim.about().parts.DS1) !== ${JSON.stringify(before)}`, 10);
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
    await browser.drop([`${boards}hardware`]);
    await browser.until("boardsim.about().board === 'Demo'", 20);
    assert.equal((await about()).parts.DS1.state.on, false, "there is no program yet");
    await browser.drop([`${boards}firmware/demo.elf`]);
    await browser.pause(700);
    await picture("5-program");
    await browser.key("Enter", { number: 13 });
    await browser.until("boardsim.about().parts.DS1.state.on", 20);
    await picture("6-runs");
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
