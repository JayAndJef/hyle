// Tries the page in Chrome: node web/test.mjs [picture.png]
//
// `cargo xtask web` has to build it first. The test starts Hyle, types `reboot`, and waits
// until Hyle starts a second time. That needs the keyboard, the screen server, a terminal,
// the shell and the file server, so nobody has to read the screen. Then it types `shutdown`,
// and waits until the page says that the computer is off.
//
// After that, it starts Hyle with the Unix programs. There, `bash` has to run before `reboot` does.
//
// The server here sends no special headers, as GitHub Pages. CHROME names another program.

import { spawn } from "node:child_process";
import { createReadStream, mkdtempSync, rmSync, statSync, writeFileSync } from "node:fs";
import { createServer } from "node:http";
import { tmpdir } from "node:os";
import { extname, join, normalize } from "node:path";
import { setTimeout as sleep } from "node:timers/promises";

const SITE = join(import.meta.dirname, "../target/site");
const TYPES = { ".html": "text/html", ".js": "text/javascript", ".wasm": "application/wasm" };
const LIMIT = 120_000; // A slow computer needs several times as long as a laptop.

const server = createServer((request, response) => {
  const path = decodeURIComponent(new URL(request.url, "http://localhost").pathname);
  const file = join(SITE, normalize(path), path.endsWith("/") ? "index.html" : "");
  if (!statSync(file, { throwIfNoEntry: false })?.isFile()) return response.writeHead(404).end();
  response.writeHead(200, { "Content-Type": TYPES[extname(file)] ?? "application/octet-stream" });
  createReadStream(file).pipe(response);
});
await new Promise((ready) => server.listen(0, "127.0.0.1", ready));

const profile = mkdtempSync(join(tmpdir(), "hyle-web-"));
const chrome = spawn(
  process.env.CHROME ?? "google-chrome-stable",
  ["--headless=new", "--remote-debugging-port=0", `--user-data-dir=${profile}`,
    "--window-size=1300,1300", "--no-first-run", "about:blank"],
  { stdio: ["ignore", "ignore", "pipe"] },
);

/** Resolves once `check` returns something, or fails after the limit. */
async function until(what, check) {
  const end = Date.now() + LIMIT;
  while (Date.now() < end) {
    const found = await check();
    if (found) return found;
    await sleep(250);
  }
  throw new Error(`waited too long for ${what}`);
}

async function run() {
  // Chrome prints on which port it listens.
  let printed = "";
  chrome.stderr.on("data", (data) => (printed += data));
  chrome.on("error", (error) => (printed += error));
  const port = await until("Chrome", () => /127\.0\.0\.1:(\d+)/.exec(printed)?.[1]);
  const pages = await (await fetch(`http://127.0.0.1:${port}/json`)).json();
  const socket = new WebSocket(pages.find((page) => page.type === "page").webSocketDebuggerUrl);
  await new Promise((ready) => (socket.onopen = ready));
  const waiting = new Map();
  socket.onmessage = ({ data }) => {
    const { id, result } = JSON.parse(data);
    waiting.get(id)?.(result);
    waiting.delete(id);
  };
  let last = 0;
  const send = (method, params = {}) =>
    new Promise((ready) => {
      waiting.set(++last, ready);
      socket.send(JSON.stringify({ id: last, method, params }));
    });
  const evaluate = async (expression) =>
    (await send("Runtime.evaluate", { expression, returnByValue: true, userGesture: true })).result
      ?.value;
  const press = async (...codes) => {
    for (const type of ["rawKeyDown", "keyUp"]) {
      for (const code of codes) {
        await send("Input.dispatchKeyEvent", { type, code });
        await sleep(40);
      }
    }
  };
  const text = (id) => evaluate(`document.getElementById("${id}")?.textContent`);
  const starts = async () => {
    const state = await text("state");
    if (/stopped|cannot/.test(state)) throw new Error(state);
    return ((await text("log")) ?? "").split("hyle: booted").length - 1;
  };

  const savePicture = async () => {
    if (!process.argv[2]) return;
    const { data } = await send("Page.captureScreenshot", { format: "png" });
    writeFileSync(process.argv[2], Buffer.from(data, "base64"));
  };

  const began = Date.now();
  const seconds = () => `${((Date.now() - began) / 1000).toFixed(1)} s`;
  const OTHER_KEYS = { " ": ["Space"], "-": ["Minus"], "&": ["ShiftLeft", "Digit7"] };
  // The shell takes some more seconds after the start, and hears nothing before that.
  const enter = async (command) => {
    for (const c of command) await press(...(OTHER_KEYS[c] ?? [`Key${c.toUpperCase()}`]));
    await sleep(500);
    await savePicture();
    await press("Enter");
    await sleep(3000);
  };
  const start = async (button) => {
    // Without the first step, the browser could keep the page as it is.
    await send("Page.navigate", { url: "about:blank" });
    await send("Page.navigate", { url: `http://127.0.0.1:${server.address().port}/try/` });
    await until("the button", () =>
      evaluate(`(() => { const b = document.getElementById("${button}");
        if (!b || b.disabled || b.parentElement.hidden) return false; b.click(); return true })()`),
    );
    await until("the first start", async () => (await starts()) > 0);
    console.log(`Hyle has started after ${seconds()}`);
  };
  try {
    await start("start");
    await until("the second start", async () => {
      await enter("reboot");
      return (await starts()) > 1;
    });
    console.log(`the shell has restarted it after ${seconds()}`);
    await until("the end", async () => {
      await enter("shutdown");
      return /switched the computer off/.test(await text("state"));
    });
    console.log(`the shell has switched it off after ${seconds()}`);
    await start("start-unix");
    await until("the start after bash", async () => {
      await enter("bash -c true && reboot");
      return (await starts()) > 1;
    });
    console.log(`bash has run after ${seconds()}`);
  } catch (error) {
    await savePicture();
    console.error(`The log of the page:\n${await text("log")}`);
    throw error;
  } finally {
    socket.close();
  }
}

let failed = false;
try {
  await run();
} catch (error) {
  failed = true;
  console.error(`ERROR ${error.message}`);
}
chrome.kill();
await new Promise((gone) => (chrome.exitCode === null ? chrome.once("exit", gone) : gone()));
rmSync(profile, { recursive: true, force: true, maxRetries: 5 });
process.exit(failed ? 1 : 0);
