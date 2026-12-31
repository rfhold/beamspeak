// Browser interop test: the real web client in headless Firefox against the
// real server and native probe. Run through scripts/test-browser.sh.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { generateKeyPairSync } from "node:crypto";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join as joinPath } from "node:path";
import { launch, sleep, until } from "./firefox.mjs";

const PORT = 18792;
const WEB = 18793;
const url = `ws://127.0.0.1:${PORT}`;
const children = new Set();

function run(program, args) {
  const child = spawn(program, args, { stdio: ["ignore", "pipe", "inherit"] });
  children.add(child);
  const process = { child, log: "" };
  child.stdout.on("data", (chunk) => (process.log += chunk));
  process.exited = new Promise((resolve) => child.once("exit", resolve));
  process.stop = () => {
    child.kill();
    children.delete(child);
    return process.exited;
  };
  return process;
}

const serve = async (...options) => {
  const server = run("target/debug/beamspeak-server", [
    `127.0.0.1:${PORT}`, "--video-port", "18795", "--web-dir", "target/web", "--web-addr", `127.0.0.1:${WEB}`,
    ...options,
  ]);
  await until("server", () => server.log.includes("web client"));
  return server;
};
const probe = (...args) =>
  run("target/debug/examples/probe", [url, "--seconds", "300", ...args]);

// What the probe heard in its most recent full second.
async function probeHears(target, accept, what) {
  const from = target.log.length;
  await until(what, () =>
    [...target.log.slice(from).matchAll(/heard hz=([\d.]+) left=([\d.]+)/g)]
      .slice(1)
      .some(([, hz, level]) => accept(Number(hz), Number(level))),
  );
}
const tone = (hz) => (heard, level) => Math.abs(heard - hz) < 15 && level > 0.01;
const silence = (_, level) => level < 0.0005;

const join = async (page) => {
  // The field for the server's address has focus once the page is ready.
  await until("form", () => page.eval(`document.activeElement?.id === "server"`));
  await page.selectAll();
  await page.keys(url, "Enter");
  await online(page);
  await enterLobby(page);
};
const enterLobby = async (page) => {
  await until("no channel at first", () => page.eval(`document.getElementById("chat").hidden`));
  await until("lobby", () => page.count(`[data-channel="lobby"]`));
  await page.click(`[data-channel="lobby"]`);
  await until("channel", async () => (await page.text("title")) === "lobby");
};
const online = (page, seconds) =>
  until("connection", async () => (await page.text("status")) === "Connected", seconds);
const resumed = async (page) => {
  await online(page);
  await until("restored lobby", async () => (await page.text("title")) === "lobby");
  assert.equal(await page.text("voice"), "Join voice");
  assert.equal(await page.count("#playback audio"), 0);
};
const nameOf = (page) => page.text("name");
const live = (page) =>
  until("microphone", async () => (await page.text("audio")) === "microphone live");
// Sends a message that is awkward to type.
const say = async (page, text) => {
  await page.eval(`(() => {
    const input = document.getElementById("text");
    input.value = ${JSON.stringify(text)};
    input.dispatchEvent(new Event("input"));
    input.focus();
  })()`);
  await page.keys("Enter");
};
const pageHears = (page, hz) =>
  until(`page to hear ${hz} Hz`, async () =>
    (await page.heard()).some((heard) => Math.abs(heard.hz - hz) < 12 && heard.db > -50),
  );
const step = (name) => console.log(`ok - ${name}`);

const FAKE_MIC_HZ = 1000;
const prefs = {
  "media.navigator.streams.fake": true,
  "media.navigator.audio.fake_frequency": FAKE_MIC_HZ,
  "media.navigator.permission.disabled": true,
  "media.autoplay.default": 0,
  "browser.shell.checkDefaultBrowser": false,
  "datareporting.policy.dataSubmissionEnabled": false,
};

// What needs a browser but no other participant.
async function interfaceTests(page) {
  const last = (expression) =>
    page.eval(`(() => { const body = [...document.querySelectorAll("#logs .body")].at(-1); return ${expression}; })()`);
  const said = async (text, done) => {
    // Counting would not do: the oldest message goes once there are too many.
    await last("void (window.previous = body)");
    await say(page, text);
    await until("own message", () => last("body !== window.previous"));
    return last(done);
  };

  assert.deepEqual(
    await said(
      "# Big\n**bold** `code`\n\n- a\n  - b\n\n3. c\n\n```rust\nlet x = 1 < 2;\n```\n\n|h|\n|-|\n|d|",
      `["[role=heading]", "strong", "p code", "ul ul", "ol[start='3']", "pre", "th", "td"]
        .map((it) => body.querySelector(it)?.textContent.trim())`,
    ),
    ["Big", "bold", "code", "b", "c", "let x = 1 < 2;", "h", "d"],
  );
  step("Markdown becomes elements");

  const hostile = [
    "[a](javascript:window.pwned=1)", "[b](data:text/html,x)", "[c](file:///etc/passwd)",
    "![d](http://127.0.0.1:1/x.png)", "<script>window.pwned=1</script>",
    "<b onclick=x>e</b>", "<javascript:window.pwned=1>",
  ].join("\n\n");
  assert.deepEqual(
    await said(hostile, `[body.querySelectorAll("a, img, script, b, [onclick]").length, body.textContent.includes("<script>")]`),
    [0, true],
  );
  assert.deepEqual(
    await said(
      "[x](https://a.example/1) see https://b.example/2.",
      `[...body.querySelectorAll("a")].map((a) => [a.href, a.title, a.rel, a.target])`,
    ),
    ["https://a.example/1", "https://b.example/2"].map((it) => [it, it, "noopener noreferrer", "_blank"]),
  );
  for (const open of [">", "1. ", "*a ", "["]) {
    await said(open.repeat(Math.floor(4096 / open.length) - 1) + "x", "true");
  }
  assert.equal(await said(">".repeat(4000) + "x", `body.className`), "body plain");
  assert.equal(await page.eval("window.pwned ?? null"), null);
  step("hostile Markdown is harmless");

  await say(page, "x".repeat(4097));
  assert.equal(await page.text("hint"), "Too long by 1 bytes");
  assert.equal(await page.eval(`document.getElementById("send").disabled`), true);
  await say(page, "fits");
  step("messages that are too long cannot be sent");

  const scroll = (expression) =>
    page.eval(`(() => { const log = document.querySelector(".log:not([hidden])"); return ${expression}; })()`);
  await scroll(`(() => {
    // Fills it up without the server, which limits how fast one may talk.
    const row = log.querySelector(".row:has(strong)").cloneNode(true);
    row.dataset.fixture = "";
    while (log.firstChild.childElementCount < 9999) log.firstChild.prepend(row.cloneNode(true));
  })()`);
  await said("newest", "true");
  assert.equal(await scroll("log.scrollTop"), 0);
  const cost = await scroll(`(async () => {
    const frame = () => new Promise(requestAnimationFrame);
    let worst = 0;
    for (let i = 0; i < 30; i++) {
      log.scrollBy(0, -2000);
      const start = performance.now();
      log.scrollTop;
      await frame();
      await frame();
      worst = Math.max(worst, performance.now() - start);
    }
    return worst;
  })()`);
  console.log(`# 10,000 messages: slowest two frames while scrolling took ${cost.toFixed(0)} ms`);
  assert.ok(cost < 200);
  const reading = await scroll("log.scrollTop");
  assert.ok(reading < -10000);
  const others = [probe("--greet", "arrives while reading"), probe()];
  await until("greeting", () => last(`body.textContent === "arrives while reading"`));
  for (const other of others) await other.stop();
  assert.ok((await scroll("log.scrollTop")) < -10000, "reading is not interrupted");
  await until("button", () => page.eval(`!document.getElementById("latest").hidden`));
  const draft = (text) => page.eval(`(() => {
    const input = document.getElementById("text");
    input.value = ${JSON.stringify(text)};
    input.dispatchEvent(new Event("input"));
    const box = (id) => document.getElementById(id).getBoundingClientRect();
    return [box("text").height, box("latest").bottom < box("composer").top];
  })()`);
  const [[tall, apart], [short]] = [await draft("x\n".repeat(30)), await draft("")];
  assert.ok(apart, "a tall draft leaves the button free");
  assert.ok(short < 40 && tall > 150 && tall < 200, `field heights ${short} and ${tall}`);
  await page.click("#latest");
  await until("latest", async () => (await scroll("log.scrollTop")) === 0);
  assert.equal(await scroll(`log.querySelectorAll(".row").length`), 10000);
  step("long histories scroll smoothly and stay put while being read");

  await page.click("#channel");
  await page.keys("#attic", "Enter");
  await until("channel", async () => (await page.text("title")) === "attic");
  assert.equal(await scroll(`log.querySelectorAll(".body").length`), 0);
  await page.click(`[data-channel="lobby"]`);
  await until("channel", async () => (await page.text("title")) === "lobby");
  step("channels keep their own messages");

  // The accessibility checks only need the real messages.
  await scroll(`void log.querySelectorAll("[data-fixture]").forEach(row => row.remove())`);
  for (const [role, name] of [
    ["textbox", "Message"], ["textbox", "Open a channel by name"], ["button", "lobby"],
    ["button", "Join voice"], ["button", "Send"], ["button", "Leave this server"],
    ["log", "Messages"], ["navigation", "Channels"], ["complementary", "People"],
  ]) {
    assert.ok(await page.offers(role, name), `no ${role} named ${name}`);
  }
  step("assistive technology finds every control");

  await page.resize(360, 640);
  assert.deepEqual(
    await page.eval(`["#text", "#send", "#voice", "#channels", "#leave"].filter((it) => {
      const box = document.querySelector(it).getBoundingClientRect();
      return !(box.width > 0 && box.left >= 0 && box.top >= 0 && box.bottom <= innerHeight && (it === "#channels" || box.right <= innerWidth));
    })`),
    [],
  );
  assert.equal(await page.eval("document.documentElement.scrollWidth"), 360);
  assert.ok((await scroll("log.clientHeight")) > 200);
  await page.resize(1080, 720);
  step("everything fits a phone");

  await page.click("#leave");
  await page.reload();
  await until("Leave survives reload", () => page.eval(`document.activeElement?.id === "server"`));
  await page.selectAll();
  await page.keys("nonsense", "Enter");
  assert.equal(await page.count("#server:invalid"), 1);
  assert.equal(await page.eval(`document.getElementById("window").hidden`), true);
  await page.selectAll();
  await page.keys("ws://a b", "Enter");
  await until("complaint", async () => (await page.text("problem")).startsWith("Cannot connect"));
  await page.selectAll();
  await page.keys(url, "Enter");
  await online(page);
  await enterLobby(page);
  step("leaving works and a bad address is explained");
}

// On a server that does not relay voice.
async function directTests(page) {
  await join(page);
  await page.keys("F2");
  await until("explanation", async () => (await page.text("logs")).includes("your IP address"));
  assert.equal(await page.text("voice"), "Join voice");
  step("direct voice is refused unless the user allowed it");

  // The smaller id makes the offers. A middling one for the probe lets new
  // page sessions soon land on either side of it.
  let peer;
  for (let middling = false; !middling; ) {
    await peer?.stop();
    peer = probe("--direct-voice");
    const own = await until("probe", () => peer.log.match(/^me (\S)/m));
    middling = "456789ab".includes(own[1]);
  }
  const roles = new Set();
  for (let attempt = 0; roles.size < 2 && attempt < 20; attempt++) {
    const from = peer.log.length;
    await page.reload();
    await resumed(page);
    await page.click("#leave");
    await until("form", () => page.eval(`document.activeElement?.id === "server"`));
    assert.equal(await page.eval(`document.getElementById("direct").checked`), false);
    await page.click("#direct");
    await page.click("#server");
    await join(page);
    await page.keys("F2");
    await probeHears(peer, tone(FAKE_MIC_HZ), "browser microphone in a new session");
    await pageHears(page, 440);
    const joined = new RegExp(`^joined ${await nameOf(page)} me=(\\S+) them=(\\S+)$`, "m");
    const [, probeId, pageId] = peer.log.slice(from).match(joined);
    roles.add(pageId < probeId ? "offers" : "answers");
  }
  assert.equal(roles.size, 2, "both signaling roles should occur");
  await page.click("#leave");
  await peer.stop();
  step("direct voice works as both offerer and answerer");
}

async function deleteDevice(page) {
  await page.eval(`new Promise((resolve, reject) => {
    const request = indexedDB.deleteDatabase("beamspeak.identity");
    request.onsuccess = () => resolve();
    request.onerror = request.onblocked = (event) => reject(new Error(event.type));
  })`);
}

async function newGuest(page) {
  await deleteDevice(page);
  await page.eval("localStorage.clear()");
}

// On a server that admits only its owner and whoever they invite.
async function inviteTests(web) {
  const page = await firefox.page(web);
  await until("form", () => page.eval(`document.activeElement?.id === "server"`));
  await deleteDevice(page);
  await page.reload();
  await until("missing identity refused", async () => (await page.text("problem")).includes("missing or damaged"));
  await page.eval(`localStorage.removeItem("beamspeak.identity")`);
  await page.eval(`localStorage.setItem("beamspeak.room", "wss://example.test\\nlobby")`);
  await page.reload();
  await until("missing identity with saved room refused", async () => (await page.text("problem")).includes("missing or damaged"));
  await page.eval(`localStorage.removeItem("beamspeak.room")`);
  await page.eval(`void localStorage.setItem("beamspeak.identity", "${hex(owner.d)}")`);
  await page.reload();
  await join(page);
  assert.equal(await page.eval(`localStorage.getItem("beamspeak.identity").startsWith("protected-v1:")`), true);
  assert.equal(await page.eval(`new Promise((resolve, reject) => {
    const request = indexedDB.open("beamspeak.identity");
    request.onerror = () => reject(request.error);
    request.onsuccess = () => {
      const db = request.result;
      const read = db.transaction("device").objectStore("device").get("identity");
      db.close();
      read.onerror = () => reject(read.error);
      read.onsuccess = () => {
        const { key, ciphertext } = read.result;
        resolve(!key.extractable && key.algorithm.name === "AES-GCM" && ciphertext.byteLength === 80);
      };
    };
  })`), true);
  step("a missing device is refused and a legacy owner migrates to protected storage");
  await page.click("#members");
  await page.eval(`document.getElementById("invited").value = "2"`);
  await page.click("#invite");
  const link = await until("invite", () => page.eval(`document.getElementById("link").value`));
  // Without TLS there is no telling where the web client is.
  const code = link.slice(link.indexOf("#"));
  const instructions = (words) => until(words, async () => (await page.text("instructions")).includes(words));
  await instructions("up to 2 people");
  await newGuest(page);

  const guest = await firefox.page(`${web}${code}`);
  await until("form", () => guest.eval(`document.activeElement?.id === "server"`));
  assert.equal(await guest.eval("location.hash"), "", "the code leaves the address bar");
  assert.ok((await guest.eval(`document.getElementById("server").value`)).endsWith(code));
  await guest.selectAll();
  await guest.keys(link);
  await guest.click("#alias");
  await guest.keys("Ann", "Enter");
  await online(guest);
  assert.equal(await nameOf(guest), "Ann");
  assert.equal(await guest.eval(`document.getElementById("managing").hidden`), true);
  const listed = async () => /Ann(.*)Remove/s.exec(await page.text("roster-lists"))?.[1].includes("Member");
  await until("Ann among the members", listed, 30);
  assert.ok(!(await page.text("roster-lists")).includes("Here now"), "nobody learns who is there");
  await instructions("one person");
  await guest.click("#leave");
  await guest.reload();

  await join(guest);
  assert.equal(await nameOf(guest), "Ann", "the alias is remembered");
  await newGuest(guest);
  await guest.reload();
  await until("form", () => guest.eval(`document.activeElement?.id === "server"`));
  await guest.selectAll();
  await guest.keys(link, "Enter");
  await online(guest);
  await until("no invite left", async () => !(await page.text("roster-lists")).includes("Open invites"));
  await newGuest(guest);
  await guest.reload();
  await until("form", () => guest.eval(`document.activeElement?.id === "server"`));
  await guest.selectAll();
  await guest.keys(link, "Enter");
  await until("refusal", async () =>
    guest.eval(`document.body.textContent.includes("already used")`));
  await guest.close();
  await page.close();
  step("an invite lets in as many people as it is for, under names of their choice");
}

const owner = generateKeyPairSync("ed25519").privateKey.export({ format: "jwk" });
const hex = (part) => Buffer.from(part, "base64url").toString("hex");
const folder = mkdtempSync(joinPath(tmpdir(), "beamspeak-invites-"));

let firefox;
try {
  let server = await serve();
  firefox = await launch(18794, prefs);
  const page = await firefox.page(`http://127.0.0.1:${WEB}/`);
  await join(page);
  const identity = await nameOf(page);
  step("page loads and authenticates");

  const markup = "<img src=x onerror=window.pwned=1>";
  const first = probe("--greet", markup);
  await until("probe", async () => (await page.count("#people li")) === 1);
  assert.ok(!/^joined/m.test(first.log), "nobody learns who only reads");
  await page.keys("hello from the browser", "Enter");
  await until("text at probe", () => /^chat .*: hello from the browser$/m.test(first.log));
  step("browser text reaches the native client");

  await page.click("#voice");
  await probeHears(first, tone(FAKE_MIC_HZ), "browser microphone at the probe");
  await pageHears(page, 440);
  await until("speaking marks", async () => (await page.count("#people .speaking > .avatar")) === 2);
  assert.equal(await page.text("audio"), "microphone live");
  step("voice flows both ways between browser and native");

  assert.equal(await page.eval("document.activeElement.id"), "text", "typing goes on after a click");
  await page.click("#mute");
  await probeHears(first, silence, "silence after mute");
  assert.equal(await page.eval("document.activeElement.id"), "text", "typing goes on after a click");
  await pageHears(page, 440);
  await page.keys("F3");
  await probeHears(first, tone(FAKE_MIC_HZ), "browser microphone after unmute");
  step("mute silences only the microphone");

  const extras = [];
  for (const hz of [600, 750]) {
    extras.push(probe("--hz", String(hz)));
    await pageHears(page, hz);
  }
  await pageHears(page, 440);
  await page.resize(360, 640);
  const size = "[document.documentElement.scrollWidth, document.documentElement.scrollHeight]";
  assert.deepEqual(await page.eval(size), [360, 640], "no scrollbars around the page");
  await page.resize(1080, 720);
  for (const extra of extras) await extra.stop();
  step("a browser hears three others at once");

  await server.stop();
  await until("disconnect", async () => (await page.text("status")) === "Reconnecting");
  await say(page, "a draft");
  assert.equal(await page.eval("document.getElementById('text').value"), "a draft");
  server = await serve();
  await online(page, 30);
  await page.keys("Enter");
  await until("draft at probe", () => /^chat .*: a draft$/m.test(first.log));
  await probeHears(first, tone(FAKE_MIC_HZ), "voice after a server restart");
  await pageHears(page, 440);
  step("voice and an unsent message survive a server restart");

  // Its connections stay open, as they do when a machine loses power.
  server.child.kill("SIGSTOP");
  await until("silence to be noticed", async () => (await page.text("status")) === "Reconnecting", 25);
  server.child.kill("SIGCONT");
  await online(page, 30);
  await pageHears(page, 440);
  step("a server that falls silent is given up on");

  await page.keys("F2");
  await probeHears(first, silence, "silence after leaving voice");
  assert.equal(await page.count("#playback audio"), 0);
  await page.reload();
  await resumed(page);
  assert.equal(await nameOf(page), identity);
  // They greet whoever they see.
  await page.keys("F2");
  await until("greeting", async () => (await page.text("logs")).includes(markup));
  assert.equal(await page.eval("window.pwned ?? null"), null);
  assert.equal(await page.count("#logs img"), 0);
  await page.keys("F2");
  step("identity survives reload and remote text stays text");
  await first.stop();

  await interfaceTests(page);

  // Firefox opens the microphone only for a focused window, so the first page
  // must finish before the second takes focus.
  await page.keys("F2");
  await live(page);
  const other = await firefox.page(`http://127.0.0.1:${WEB}/`);
  await resumed(other);
  await other.keys("F2");
  await live(other);
  await pageHears(page, FAKE_MIC_HZ);
  await pageHears(other, FAKE_MIC_HZ);
  step("voice flows between two browsers");
  await other.click("#leave");
  await other.close();
  await page.click("#leave");
  await page.close();
  await server.stop();

  server = await serve("--direct-voice");
  await directTests(await firefox.page(`http://127.0.0.1:${WEB}/`));
  await server.stop();

  server = await serve("--owner", hex(owner.x), "--store", joinPath(folder, "store.sqlite"), "--members");
  await inviteTests(`http://127.0.0.1:${WEB}/`);
  await server.stop();
  server = await serve();
  await firefox.close();

  firefox = await launch(18794, {
    ...prefs,
    "media.navigator.permission.disabled": false,
    "permissions.default.microphone": 2,
  });
  const denied = await firefox.page(`http://127.0.0.1:${WEB}/`);
  await join(denied);
  const speaker = probe();
  await denied.keys("F2");
  await until("denial", async () => (await denied.text("audio")).startsWith("listening only"));
  await pageHears(denied, 440);
  step("a denied microphone still allows listening");
  console.log("PASS");
} catch (error) {
  console.error(error);
  process.exitCode = 1;
} finally {
  await firefox?.close();
  for (const child of children) child.kill();
  rmSync(folder, { recursive: true, force: true });
}
await sleep(100);
process.exit();
