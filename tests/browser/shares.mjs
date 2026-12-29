// People share screens and cameras in the web client. Only the browser's own
// dialog for choosing a screen is replaced. With CHROME, this uses that program.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, writeFileSync } from "node:fs";
import { join } from "node:path";
import * as chrome from "./chrome.mjs";
import * as firefox from "./firefox.mjs";
import { fakeScreen } from "./pretend.mjs";
const { sleep, until } = firefox;

const [PORT, WEB, DRIVER] = [18860, 18865, 18866];
const url = `ws://127.0.0.1:${PORT}`;
const SHOTS = process.env.SHOTS;
if (SHOTS) mkdirSync(SHOTS, { recursive: true });
const step = (name) => console.log(`ok - ${name}`);

const server = spawn("target/debug/beamspeak-server", [
  `127.0.0.1:${PORT}`, "--web-dir", "target/web", "--web-addr", `127.0.0.1:${WEB}`,
], { stdio: ["ignore", "pipe", "inherit"] });
let log = "";
server.stdout.on("data", (it) => (log += it));
let browser;
const pages = {};
const shot = async (page, name) => {
  if (!SHOTS) return;
  await page.activate?.();
  await sleep(300);
  writeFileSync(join(SHOTS, `${name}.png`), Buffer.from(await page.screenshot(), "base64"));
};
try {
  await until("the server", () => log.includes("web client"));
  assert.match(log, /sharing: /);
  browser = process.env.CHROME
    ? await chrome.launch(process.env.CHROME, [
      "--disable-features=WebRtcHideLocalIpsWithMdns", "--window-size=1080,720",
      "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
    ])
    : await firefox.launch(DRIVER, {
      "media.navigator.streams.fake": true,
      "media.navigator.permission.disabled": true,
      "media.autoplay.default": 0,
      "media.peerconnection.ice.obfuscate_host_addresses": false,
      "browser.shell.checkDefaultBrowser": false,
      "datareporting.policy.dataSubmissionEnabled": false,
    });
  const holds = (what, page, code, seconds = 20) =>
    until(what, () => page.eval(code).catch(() => false), seconds);
  const press = (page, id) => page.eval(`void document.getElementById("${id}").click()`);
  // Under own addresses, as pages from the same one share an identity.
  for (const name of ["Ann", "Bob", "Eve"]) {
    const page = (pages[name] = await browser.page(`http://${name.toLowerCase()}.localhost:${WEB}/`));
    await holds("the form", page, `!!document.getElementById("server") && !document.getElementById("welcome").classList.contains("loading")`);
    await page.eval(`(() => {
      ${fakeScreen};
      const fill = (id, value) => { const it = document.getElementById(id); it.value = value; it.dispatchEvent(new Event("input", { bubbles: true })); };
      fill("server", "${url}");
      fill("alias", "${name}");
      document.getElementById("connect").requestSubmit();
    })()`);
    await holds("a connection", page, `document.getElementById("status")?.textContent === "Connected"`);
    await holds("the channel", page, `(() => {
      const it = [...document.querySelectorAll("#channels button")].find((it) => it.textContent.includes("lobby"));
      it?.click();
      return document.getElementById("title").textContent === "lobby";
    })()`);
    assert.equal(await page.eval(`document.getElementById("share").hidden`), true);
    await press(page, "voice");
    await holds("voice", page, `document.getElementById("voice").textContent === "Leave" && !document.getElementById("share").hidden && !document.getElementById("camera").hidden`);
  }
  const { Ann: ann, Bob: bob, Eve: eve } = pages;
  const offers = (page) => page.eval(`[...document.querySelectorAll("#shares .offer strong")].map((it) => it.textContent).join()`);
  const click = (page, share, action) =>
    page.eval(`void document.querySelector('#shares ${share} [data-action="${action}"]').click()`);
  // The width of the picture and a color in it, once it moves.
  const sees = (page, share) => page.eval(`(async () => {
    const video = document.querySelector("#shares ${share} video");
    if (!video?.videoWidth) return null;
    const canvas = Object.assign(document.createElement("canvas"), { width: 16, height: 9 });
    const draw = canvas.getContext("2d");
    draw.drawImage(video, 0, 0, 16, 9);
    return { width: video.videoWidth, color: [...draw.getImageData(8, 7, 1, 1).data.slice(0, 3)],
      muted: video.muted, sounds: video.srcObject.getAudioTracks().length, time: video.currentTime };
  })()`);
  const isRed = ([r, g, b]) => r > 150 && g < 90 && b < 90;
  const watches = async (page, share, width) => {
    const seen = await until(`a picture ${width} wide`, async () => {
      const it = await sees(page, share).catch(() => null);
      return it?.width >= width && it;
    }, 30);
    await until("moving pictures", async () => (await sees(page, share)).time > seen.time, 10);
    return sees(page, share);
  };

  await press(ann, "share");
  await holds("her own", ann, `document.querySelector("#shares .own strong")?.textContent === "You share a window"`);
  assert.equal(await ann.eval(`document.querySelector("#shares .own small").textContent`), "Nobody watches yet");
  // A copy would go on capturing after the end.
  assert.equal(await ann.eval(`document.querySelector("#shares .own video").srcObject === window.pretend.stream`), true);
  for (const page of [bob, eve]) {
    await until("the offer", async () => (await offers(page)) === "Ann shares a window");
    assert.equal(await page.eval(`document.querySelector("#shares .offer video").hidden`), true);
  }
  await shot(bob, "share-offer");
  await click(bob, ".offer", "watch");
  const large = await watches(bob, ".full", 1280);
  assert.ok(isRed(large.color), `${large.color}`);
  assert.equal(large.muted, false);
  await holds("who watches", ann, `document.querySelector("#shares .own small").textContent === "Bob watches"`);
  await shot(bob, "share-full");
  await shot(ann, "share-own");
  assert.equal(await sees(eve, ".offer"), null, "Eve did not ask for it");
  step("a share is offered, and only those who want to watch it do");

  await click(eve, ".offer", "watch");
  await watches(eve, ".full", 1280);
  await holds("both", ann, `document.querySelector("#shares .own small").textContent.split(/, | /).sort().join() === "Bob,Eve,watch"`);
  const before = (await sees(bob, ".full")).time;
  await until("Bob to go on", async () => (await sees(bob, ".full")).time > before + 1);
  step("another watcher disturbs nobody");

  await press(eve, "camera");
  await until("the camera", async () => (await offers(bob)) === "Eve shares a camera");
  await click(bob, ".offer", "watch");
  await watches(bob, ".full", 320);
  const small = await until("the small size", async () => {
    const it = await sees(bob, ".small");
    return it?.width && it.width <= 480 && it;
  });
  assert.ok(isRed(small.color) && small.muted, JSON.stringify(small));
  await shot(bob, "share-two");
  if (SHOTS && bob.resize) {
    await bob.resize(390, 780);
    await shot(bob, "share-narrow");
    await bob.resize(1080, 720);
  }
  await bob.eval(`void document.querySelector("#shares .small video").click()`);
  await until("the screen large again", async () => {
    const it = await sees(bob, ".full");
    return it?.width >= 1280 && isRed(it.color);
  }, 30);
  step("a second one makes the first small, and a click swaps them");

  await click(bob, ".full", "leave");
  await until("the offer again", async () => (await offers(bob)) === "Ann shares a window");
  await holds("Eve alone", ann, `document.querySelector("#shares .own small").textContent === "Eve watches"`);
  const still = (await sees(eve, ".full")).time;
  await until("Eve to go on", async () => (await sees(eve, ".full")).time > still + 1);
  step("whoever stops watching sees nothing more, and the others go on");

  await click(bob, ".offer", "watch");
  await watches(bob, ".full", 1280);
  await click(bob, ".full", "leave");
  await until("the offer once more", async () => (await offers(bob)) === "Ann shares a window");
  await holds("Eve alone again", ann, `document.querySelector("#shares .own small").textContent === "Eve watches"`);
  step("they can come back to it");

  await ann.eval(`void Object.assign(window.pretend.canvas, { width: 1407, height: 1002 })`);
  await until("the new size", async () => {
    const { width } = await sees(eve, ".full");
    return width > 1350 && width < 1410;
  });
  step("the picture follows a window that changes its size");

  await ann.eval(`window.pretend.end()`);
  await holds("nothing of hers", ann, `!document.querySelector("#shares .own")`);
  assert.equal(await ann.eval(`window.pretend.stream.getTracks().every((it) => it.readyState === "ended")`), true);
  await until("the end at Bob's", async () => (await offers(bob)) === "");
  await holds("only her own camera", eve, `document.querySelectorAll("#shares article").length === 1`);
  await press(eve, "voice");
  await holds("no camera", bob, `document.getElementById("shares").hidden`);
  await holds("no controls", eve, `document.getElementById("share").hidden && document.getElementById("shares").hidden`);
  step("sharing ends with the browser's own button and with voice");

  const probe = spawn("target/debug/examples/probe", [url, "--hz", "0", "--seconds", "120", "--share", "--watch"], {
    stdio: ["ignore", "pipe", "inherit"],
  });
  try {
    let seen = "";
    probe.stdout.on("data", (it) => (seen += it));
    await until("the native window", async () => (await offers(bob)).endsWith("shares a window"));
    await click(bob, ".offer", "watch");
    const native = await watches(bob, ".full", 1280);
    const [r, g, b] = native.color;
    assert.ok(r < 80 && g > 140 && b < 100, `${native.color}`);
    await until("its sound", () => bob.eval(`(async () => {
      const video = document.querySelector("#shares .full video");
      const context = (window.listening ??= new AudioContext());
      await context.resume();
      const meter = (window.meter ??= Object.assign(context.createAnalyser(), { fftSize: 8192 }));
      if (!window.isWired) context.createMediaStreamSource(new MediaStream(video.srcObject.getAudioTracks())).connect(meter);
      window.isWired = true;
      const levels = new Uint8Array(meter.frequencyBinCount);
      meter.getByteFrequencyData(levels);
      const top = levels.indexOf(Math.max(...levels)) * context.sampleRate / meter.fftSize;
      return Math.max(...levels) > 60 && Math.abs(top - 700) < 20;
    })()`));
    await press(ann, "share");
    const colors = await until("Ann's window in the native client", () => {
      const found = [...seen.matchAll(/sees \d+ (\d+)x\d+ (\d+),(\d+),(\d+)/g)].at(-1);
      return found && Number(found[1]) >= 1280 && found.slice(2).map(Number);
    }, 40);
    assert.ok(isRed(colors), `${colors}`);
    const before = seen.length;
    await until("her tone", () => {
      const found = [...seen.slice(before).matchAll(/heard hz=([\d.]+) left=([\d.]+)/g)].at(-1);
      return found && Math.abs(found[1] - 440) < 5 && found[2] > 0.01;
    });
    step("browsers and native clients see and hear each other's");
  } finally {
    probe.kill();
  }
  console.log("PASS");
} catch (error) {
  console.error(error);
  for (const [name, page] of Object.entries(pages)) {
    try {
      console.error(name, JSON.stringify(await page.eval(`[...document.querySelectorAll("#shares article")].map((it) => {
        const video = it.querySelector("video");
        return [it.className, video.videoWidth, video.currentTime, video.paused, video.readyState, !!video.srcObject];
      })`)));
      console.error(name, await page.eval(`document.getElementById("shares").innerText + " | " + document.getElementById("share-problem").innerText + " | " + document.getElementById("tip").innerText`));
      if (SHOTS) await shot(page, `share-failed-${name}`);
    } catch (problem) { console.error(name, problem.message); }
  }
  process.exitCode = 1;
} finally {
  await browser?.close();
  server.kill();
}
process.exit();
