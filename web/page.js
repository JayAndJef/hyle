// Runs Hyle in QEMU inside this page: starts it, draws its screen and passes on the keys.

const find = (id) => document.getElementById(id);
const canvas = find("screen");
const starts = find("starts");
const log = find("log");

function say(text) {
  find("state").textContent = text;
}

function fail(reason) {
  console.error(reason);
  say(`Hyle has stopped: ${reason?.message ?? reason}. Reload the page to start again.`);
}

addEventListener("error", (event) => fail(event.message));
addEventListener("unhandledrejection", (event) => fail(event.reason));

/** Reports whether threads may share memory, and reloads the page once to reach that. */
async function canShareMemory() {
  if (crossOriginIsolated) {
    sessionStorage.removeItem("reloaded");
    return true;
  }
  if (!navigator.serviceWorker || sessionStorage.getItem("reloaded")) return false;
  await navigator.serviceWorker.register("headers.js");
  await navigator.serviceWorker.ready;
  sessionStorage.setItem("reloaded", "yes");
  location.reload();
  return new Promise(() => {});
}

async function bytes(path) {
  const answer = await fetch(path);
  if (!answer.ok) throw new Error(`${path} is missing (${answer.status})`);
  return answer;
}

/**
 * What each button starts: the disc image, the RAM of the virtual computer, the room for its
 * translated code in MiB, and how long Hyle takes until it hears the keys. A terminal of Hyle may use a twelfth of the RAM, and `vim` needs more
 * than 30 MiB. All must fit into the memory of QEMU, which `qemu/build.sh` sets.
 */
const KINDS = {
  "start": { image: "hyle.iso.gz", ram: "256M", code: 256, wait: "a quarter of a minute" },
  "start-unix": { image: "hyle-unix.iso.gz", ram: "1G", code: 512, wait: "40 seconds" },
};

/** Starts the virtual computer, and returns what QEMU offers to this page. */
async function startQemu(kind) {
  const packed = (await bytes(kind.image)).body;
  const image = new Response(packed.pipeThrough(new DecompressionStream("gzip")));
  const files = { "/hyle.iso": image.arrayBuffer() };
  for (const name of ["bios-256k.bin", "vgabios-stdvga.bin", "kvmvapic.bin"]) {
    files[`/bios/${name}`] = bytes(`qemu/${name}`).then((answer) => answer.arrayBuffer());
  }
  const ready = await Promise.all(
    Object.entries(files).map(async ([path, data]) => [path, new Uint8Array(await data)]),
  );
  const { default: qemu } = await import("./qemu/qemu.js");
  const print = (line) => {
    log.append(`${line}\n`);
    log.scrollTop = log.scrollHeight;
  };
  const module = {
    // The network and the disk are missing on purpose: neither would work here.
    arguments: [
      ["-M", "q35"], ["-cpu", "max"], ["-m", kind.ram],
      ["-accel", `tcg,tb-size=${kind.code}`],
      ["-L", "/bios"], ["-cdrom", "/hyle.iso"],
      ["-nic", "none"], ["-display", "none"],
      ["-serial", "file:/dev/stdout"],
    ].flat(),
    preRun: [
      () => {
        module.FS.mkdir("/bios");
        for (const [path, data] of ready) module.FS.writeFile(path, data);
      },
    ],
    print,
    printErr: print,
    onAbort: fail,
    onExit: (code) => fail(`QEMU has ended with ${code}`),
    locateFile: (name) => new URL(`qemu/${name}`, document.baseURI).href,
    mainScriptUrlOrBlob: new URL("qemu/qemu.js", document.baseURI).href,
  };
  return qemu(module);
}

/** Draws the screen whenever something has changed. */
function showScreen(qemu) {
  const context = canvas.getContext("2d", { alpha: false });
  // Seven numbers, as in `ui/wasm.c`.
  const facts = qemu._wasm_screen() >>> 2;
  let last = -1;
  let picture;
  const draw = () => {
    const [data, width, height, stride, bits, changes, isOff] =
      qemu.HEAPU32.subarray(facts, facts + 7);
    if (isOff) {
      say("Hyle has switched the computer off. Reload the page to start it again.");
      return;
    }
    requestAnimationFrame(draw);
    if (!data || !width || !height || changes === last || bits !== 32) return;
    last = changes;
    if (picture?.width !== width || picture?.height !== height) {
      canvas.width = width;
      canvas.height = height;
      picture = context.createImageData(width, height);
    }
    const to = new Uint32Array(picture.data.buffer);
    for (let y = 0; y < height; y++) {
      const from = (data + y * stride) >>> 2;
      const row = qemu.HEAPU32.subarray(from, from + width);
      for (let x = 0; x < width; x++) {
        // QEMU has blue in the lowest byte, and the browser wants red there.
        const dot = row[x];
        to[y * width + x] =
          0xff000000 | ((dot & 0xff) << 16) | (dot & 0xff00) | ((dot >>> 16) & 0xff);
      }
    }
    context.putImageData(picture, 0, 0);
  };
  draw();
}

/** What QEMU calls the keys that have another name in the browser. */
const KEYS = {
  Enter: "ret", Space: "spc", Backspace: "backspace", Tab: "tab", Escape: "esc",
  Minus: "minus", Equal: "equal", BracketLeft: "bracket_left", BracketRight: "bracket_right",
  Backslash: "backslash", Semicolon: "semicolon", Quote: "apostrophe", Backquote: "grave_accent",
  Comma: "comma", Period: "dot", Slash: "slash", IntlBackslash: "less", CapsLock: "caps_lock",
  ShiftLeft: "shift", ShiftRight: "shift_r", ControlLeft: "ctrl", ControlRight: "ctrl_r",
  AltLeft: "alt", AltRight: "alt_r", ArrowUp: "up", ArrowDown: "down", ArrowLeft: "left",
  ArrowRight: "right", Home: "home", End: "end", PageUp: "pgup", PageDown: "pgdn",
  Insert: "insert", Delete: "delete",
  NumLock: "num_lock", NumpadEnter: "kp_enter", NumpadAdd: "kp_add", NumpadSubtract: "kp_subtract",
  NumpadMultiply: "kp_multiply", NumpadDivide: "kp_divide", NumpadDecimal: "kp_decimal",
};

/** Passes on the keys while the screen has the focus. */
function passKeys(qemu) {
  const numbers = new Map();
  const held = new Set();
  const number = (code) => {
    if (!numbers.has(code)) {
      const name =
        KEYS[code] ??
        /^(?:Key|Digit)(.)$/.exec(code)?.[1].toLowerCase() ??
        code.replace(/^Numpad(\d)$/, "kp_$1");
      // QEMU answers with -1 if it does not know the name. That keeps F1 to F12 in the browser.
      numbers.set(code, qemu.ccall("wasm_key_code", "number", ["string"], [name]));
    }
    return numbers.get(code);
  };
  const pass = (event, down) => {
    const key = number(event.code);
    if (key < 0) return;
    event.preventDefault();
    if (down) held.add(key);
    else held.delete(key);
    qemu._wasm_key(key, down);
  };
  canvas.addEventListener("keydown", (event) => pass(event, 1));
  canvas.addEventListener("keyup", (event) => pass(event, 0));
  // Otherwise a key would stay pressed if it is released somewhere else, as after Alt+Tab.
  canvas.addEventListener("blur", () => {
    for (const key of held) qemu._wasm_key(key, 0);
    held.clear();
  });
}

starts.addEventListener("click", async (event) => {
  const kind = KINDS[event.target.id];
  if (!kind) return;
  starts.hidden = true;
  say("Loading …");
  const qemu = await startQemu(kind);
  showScreen(qemu);
  passKeys(qemu);
  canvas.focus();
  say(`Running. Hyle takes about ${kind.wait} to start. Then type, and click the picture if it does not react.`);
  find("full").hidden = !document.fullscreenEnabled;
});

find("full").addEventListener("click", async () => {
  await find("computer").requestFullscreen();
  // Where this exists, Ctrl+W and the like reach Hyle too. Holding Esc leaves.
  await navigator.keyboard?.lock?.().catch(() => {});
  canvas.focus();
});

if (await canShareMemory()) {
  for (const button of starts.children) button.disabled = false;
  say("Ready.");
} else {
  starts.hidden = true;
  say("This browser cannot run it: threads that share memory are missing. A current Chrome, Edge or Firefox on a computer can.");
}
