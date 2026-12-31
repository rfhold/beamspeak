// The 3D client in headless Firefox, in a tower of two servers. Run through
// scripts/test-browser.sh.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { generateKeyPairSync } from "node:crypto";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { launch, sleep, until } from "./firefox.mjs";
import { stored } from "./stored.mjs";

const HOME = 18796;
const FAR = 18806;
const WEB = 18799;
const FAKE_MIC_HZ = 1000;
// Just above the floor of the upper lobbies, where being off a little means
// the lower ones.
const [LEFT, RIGHT] = [[150, 250], [1000, 250]];
const url = (port) => `ws://127.0.0.1:${port}`;
const children = [];
const step = (name) => console.log(`ok - ${name}`);

function run(program, args) {
  const child = spawn(program, args, { stdio: ["ignore", "pipe", "inherit"] });
  children.push(child);
  const process = { log: "" };
  child.stdout.on("data", (chunk) => (process.log += chunk));
  return process;
}
const probe = (...args) => run("target/debug/examples/probe", ["--seconds", "300", ...args]);
const hears = (target, what, hz = FAKE_MIC_HZ) => {
  const from = target.log.length;
  return until(what, () =>
    [...target.log.slice(from).matchAll(/heard hz=([\d.]+) left=([\d.]+) right=([\d.]+)/g)]
      .slice(1)
      .some(([, heard, ...ears]) => Math.abs(heard - hz) < 15 && Math.max(...ears) > 0.005), 40);
};

const work = mkdtempSync(join(tmpdir(), "beamspeak-"));
const file = join(work, "tower.json");
const store = join(work, "store.sqlite");
writeFileSync(file, JSON.stringify({
  floors: [
    { left: { name: "Home", url: url(HOME), rooms: ["general"] } },
    { right: { name: "Far", url: url(FAR), rooms: ["design"] } },
  ],
}));

// The user owns the tower.
const user = generateKeyPairSync("ed25519").privateKey.export({ format: "jwk" });
const hex = (part) => Buffer.from(part, "base64url").toString("hex");

async function legacyOwner(page) {
  await page.eval(`new Promise((resolve, reject) => {
    const request = indexedDB.deleteDatabase("beamspeak.identity");
    request.onerror = request.onblocked = (event) => reject(new Error(event.type));
    request.onsuccess = () => {
      localStorage.setItem("beamspeak.identity", "${hex(user.d)}");
      resolve();
    };
  })`);
}

let firefox, page;
try {
  const far = run("target/debug/beamspeak-server", [`127.0.0.1:${FAR}`]);
  const home = run("target/debug/beamspeak-server", [
    `127.0.0.1:${HOME}`, "--store", store, `--tower=${file}`, "--owner", hex(user.x),
    "--web-dir", "target/web", "--web-addr", `127.0.0.1:${WEB}`,
  ]);
  await until("servers", () => home.log.includes("web client") && far.log.includes("server"));
  const mate = probe(url(HOME), "--channel", "tower", "--hz", "0", "--at", "2,2");
  const guest = probe(url(FAR), "--hz", "440");
  const inside = probe(url(FAR), "--channel", "design", "--hz", "0");

  firefox = await launch(18797, {
    "media.navigator.streams.fake": true,
    "media.navigator.audio.fake_frequency": FAKE_MIC_HZ,
    "media.navigator.permission.disabled": true,
    "media.autoplay.default": 0,
    "webgl.force-enabled": true,
  });
  page = await firefox.page(`http://127.0.0.1:${WEB}/`);
  await until("form", () => page.eval(`document.activeElement?.id === "server"`));
  await legacyOwner(page);
  await page.selectAll();
  await page.keys(url(HOME));
  await page.click("#visit");
  await until("tower", () => page.eval(`document.getElementById("problem")?.hidden && !!document.getElementById("tower")`), 60);
  await until("arrival", () => /^joined/m.test(mate.log), 60);
  assert.equal(await page.eval(`localStorage.getItem("beamspeak.identity").startsWith("protected-v1:")`), true);
  await sleep(3000);
  assert.doesNotMatch(guest.log, /^joined/m, "nobody is seen on another server before they talk");
  step("the 3D client arrives");

  await page.click("#tower");
  await page.keys("v");
  await until("visit", () => /^joined/m.test(guest.log), 60);
  await hears(mate, "microphone in the tower");
  await hears(guest, "microphone at the far server");
  await until("tone", async () =>
    (await page.heard()).some(({ hz, db }) => Math.abs(hz - 440) < 12 && db > -60));
  step("voice flows both ways through the home server");

  await page.keys("Enter");
  await sleep(300);
  await page.keys("hello tower", "Enter");
  await until("remark", () => /^remark .*: hello tower$/m.test(mate.log));
  await until("remark", () => /^remark .*: hello tower$/m.test(guest.log));
  step("what is typed appears in both places");
  const heardInside = () => /^joined/m.test(inside.log);
  await page.keys("r");
  // To the front, then along the corridor.
  await page.hold("s");
  await sleep(6000);
  await page.release("s");
  assert.ok(!heardInside(), "a room is not visited from the lift");
  await page.hold("d");
  await until("room", heardInside, 60);
  await hears(inside, "microphone in the room");
  await page.release("d");
  step("the lift goes up, and a room hears who comes near");

  await page.hold("a");
  await until("leaving the room", () => /linked 0\n(?!.*linked)/s.test(inside.log), 60);
  await sleep(8000);
  await page.release("a");
  await page.keys("f");
  await sleep(6000);
  // The camera shows about 49 pixels per meter, and the user is in the middle.
  await page.keys("t");
  await page.drag(RIGHT, LEFT);
  await page.keys("t");
  const floors = () => JSON.parse(stored(store, "object.tower.layout")).floors;
  await until("new order", () => floors()[1].left?.name === "Far", 10);
  assert.equal(floors()[1].right, undefined);
  assert.equal(floors()[0].left.name, "Home");
  step("an owner drags a server elsewhere, and the home server keeps it");
  writeFileSync("target/tower-browser.png", Buffer.from(await page.screenshot(), "base64"));
  await firefox.close();

  // As in LibreWolf, which claims a small texture size and a dense screen.
  firefox = await launch(18797, {
    "privacy.resistFingerprinting": true,
    "webgl.force-enabled": true,
  });
  const before = mate.log.length;
  page = await firefox.page(`http://127.0.0.1:${WEB}/`);
  // Wider than the textures it admits to.
  await page.resize(2400, 720);
  await until("form", () => page.eval(`document.activeElement?.id === "server"`));
  await legacyOwner(page);
  await page.navigate(`http://127.0.0.1:${WEB}/tower.html?server=${encodeURIComponent(url(HOME))}`);
  await until("arrival", () => /^joined/m.test(mate.log.slice(before)), 60);
  await sleep(3000);
  const { width, shown, trouble } = JSON.parse(await page.eval(`JSON.stringify({
    width: document.getElementById("tower").width,
    shown: Math.round(document.getElementById("tower").getBoundingClientRect().width - innerWidth),
    trouble: !document.getElementById("problem").hidden,
  })`));
  // The default, if it never got to drawing, is 300.
  assert.ok(width > 900 && width <= 2048, `${width} pixels`);
  assert.deepEqual([shown, trouble], [0, false]);
  step("the 3D client copes with browsers that hide what hardware they run on");
  await page.click("#tower");
  await page.keys("t");
  await sleep(300);
  const wider = ([x, y]) => [x + (2400 - 1080) / 2, y];
  await page.drag(wider(LEFT), wider(RIGHT));
  await page.keys("t");
  await until("the old order", () => floors()[1].right?.name === "Far", 10);
  step("pointing is exact there too, while the picture is enlarged");
  await page.keys("x");
  await until("tower panels", () => page.eval(`document.getElementById("words").ariaLabel === "Chat and settings"`));
  // The first row in Channels opens the plain client. Account for canvas scaling.
  const scale = await page.eval(`innerWidth / document.getElementById("view").clientWidth`);
  const textClient = [Math.round(2400 - 300 * scale), Math.round(125 * scale)];
  await page.drag(textClient, textClient);
  await until("text view", () =>
    page.eval(`document.getElementById("status")?.textContent === "Connected"`).catch(() => false));
  assert.equal(await page.eval("location.search"), "");
  step("the text client takes over from the 3D client");
  await firefox.close();

  // Another tower, with a server that lets the user in and one that does not.
  const [LOFT, CLUB, VAULT, LOFT_WEB] = [18816, 18826, 18836, 18819];
  const site = (name, port) => ({ name, url: url(port), rooms: ["general"] });
  const plan = join(work, "loft.json");
  writeFileSync(plan, JSON.stringify({
    floors: [{ left: site("Club", CLUB), right: site("Vault", VAULT) }, { left: site("Loft", LOFT) }],
  }));
  const strangers = join(work, "allowlist");
  writeFileSync(strangers, `${"ab".repeat(32)}\n`);
  run("target/debug/beamspeak-server", [`127.0.0.1:${CLUB}`]);
  run("target/debug/beamspeak-server", [`127.0.0.1:${VAULT}`, "--allowlist", strangers]);
  const loft = run("target/debug/beamspeak-server", [
    `127.0.0.1:${LOFT}`, `--tower=${plan}`, "--web-dir", "target/web", "--web-addr", `127.0.0.1:${LOFT_WEB}`,
  ]);
  await until("servers", () => loft.log.includes("web client"));
  const member = probe(url(CLUB), "--hz", "0");
  // Stands in the club, but is only in the tower.
  const spy = probe(url(LOFT), "--channel", "tower", "--hz", "0", "--at", "-7,2");
  firefox = await launch(18797, {
    "media.navigator.streams.fake": true,
    "media.navigator.audio.fake_frequency": FAKE_MIC_HZ,
    "media.navigator.permission.disabled": true,
    "media.autoplay.default": 0,
    "webgl.force-enabled": true,
  });
  page = await firefox.page(`http://127.0.0.1:${LOFT_WEB}/tower.html?server=${encodeURIComponent(url(LOFT))}`);
  await until("arrival", () => /^joined/m.test(spy.log), 60);
  await page.click("#tower");
  await page.keys("v");
  await until("visit", () => /^joined/m.test(member.log), 60);
  await hears(spy, "microphone on the lift");
  await page.hold("a");
  await sleep(1800);
  await page.release("a");
  await hears(member, "microphone in the club");
  await sleep(1000);
  const quiet = spy.log.length;
  await page.keys("Enter");
  await sleep(300);
  await page.keys("members only", "Enter");
  await until("remark", () => /^remark .*: members only$/m.test(member.log));
  await sleep(3000);
  const overheard = spy.log.slice(quiet);
  assert.doesNotMatch(overheard, /members only/);
  const levels = [...overheard.matchAll(/heard hz=[\d.]+ left=([\d.]+) right=([\d.]+)/g)]
    .slice(1).map(([, ...ears]) => Math.max(...ears));
  assert.ok(levels.length > 1 && levels.every((level) => level < 0.001), `${levels}`);
  step("what is said on another server does not reach those who are only in the tower");
  await page.hold("d");
  await sleep(8000);
  await page.release("d");
  writeFileSync("target/tower-barrier.png", Buffer.from(await page.screenshot(), "base64"));
  // Beyond the barrier, only the vault would hear the user.
  await hears(spy, "microphone in front of the barrier");
  step("a server that does not let the user in is behind a barrier");
  await firefox.close();

  // A phone: no mouse, a small screen, and the page's own text field.
  firefox = await launch(18797, {
    "ui.primaryPointerCapabilities": 1,
    "ui.allPointerCapabilities": 1,
    "dom.w3c_touch_events.enabled": 1,
    "webgl.force-enabled": true,
  });
  const landed = mate.log.length;
  page = await firefox.page(`http://127.0.0.1:${WEB}/`);
  await page.resize(390, 760);
  await until("form", () => page.eval(`document.activeElement?.id === "server"`));
  await page.selectAll();
  await page.keys(url(HOME), "Enter");
  await until("connection", () => page.eval(`document.getElementById("status").textContent === "Connected"`));
  writeFileSync("target/phone-text.png", Buffer.from(await page.screenshot(), "base64"));
  await page.click("#visit-3d");
  await until("arrival", () => /^joined/m.test(mate.log.slice(landed)), 60);
  await sleep(3000);
  const picture = async (name) => {
    const data = await page.screenshot();
    writeFileSync(`target/${name}.png`, Buffer.from(data, "base64"));
    return data;
  };
  const before3d = await picture("phone-3d");
  await page.touch([80, 510], [135, 510], 1500);
  assert.notEqual(await picture("phone-3d-walked"), before3d);
  await page.click("#words");
  await page.keys("hello from a phone", "Enter");
  await until("words", () => mate.log.slice(landed).includes("hello from a phone"));
  step("a phone goes from text to 3D, walks and says something");
  console.log("PASS");
} catch (error) {
  console.error(error);
  process.exitCode = 1;
} finally {
  const picture = await page?.screenshot().catch(() => null);
  if (picture) writeFileSync("target/tower-last.png", Buffer.from(picture, "base64"));
  await firefox?.close();
  for (const child of children) child.kill();
}
rmSync(work, { recursive: true, force: true });
await sleep(100);
process.exit();
