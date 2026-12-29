// People share screens in the 3D client, which shows them instead of heads.
// With CHROME, this uses that program.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { mkdirSync, mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sleep, until } from "./firefox.mjs";
import { fakeScreen } from "./pretend.mjs";

const [PORT, WEB, DRIVER] = [18880, 18885, 18886];
const url = `ws://127.0.0.1:${PORT}`;
const SHOTS = process.env.SHOTS;
if (SHOTS) mkdirSync(SHOTS, { recursive: true });
const step = (name) => console.log(`ok - ${name}`);
const children = [];
function run(program, args) {
  const child = spawn(program, args, { stdio: ["ignore", "pipe", "inherit"] });
  children.push(child);
  const process = { log: "" };
  child.stdout.on("data", (chunk) => (process.log += chunk));
  return process;
}

const work = mkdtempSync(join(tmpdir(), "beamspeak-screens-"));
const tower = join(work, "tower.json");
writeFileSync(tower, JSON.stringify({ floors: [{ left: { name: "Home", url, rooms: ["general"] } }] }));

let browser, page;
const shot = async (name) => {
  if (SHOTS) writeFileSync(join(SHOTS, `3d-${name}.png`), Buffer.from(await page.screenshot(), "base64"));
};
// Which part of the window has this color, and the middle of that part. Counts
// only so many pixels in a row.
const look = async (color, area = [0, 0, 1, 1], least = 1) => {
  const picture = await page.screenshot();
  return page.eval(`(async () => {
    const bytes = Uint8Array.from(atob("${picture}"), (it) => it.charCodeAt(0));
    const image = await createImageBitmap(new Blob([bytes], { type: "image/png" }));
    const [width, height] = [innerWidth, innerHeight];
    const canvas = Object.assign(document.createElement("canvas"), { width, height });
    const draw = canvas.getContext("2d");
    draw.drawImage(image, 0, 0, width, height);
    const { data } = draw.getImageData(0, 0, width, height);
    const [left, top, right, bottom] = ${JSON.stringify(area)};
    let count = 0, x = 0, y = 0;
    for (let row = Math.floor(top * height); row < bottom * height; row++) {
      let run = 0;
      for (let column = Math.floor(left * width); column <= right * width; column++) {
        const [r, g, b] = data.subarray(4 * (row * width + column));
        if (column < right * width && (${color})(r, g, b)) {
          run++;
          continue;
        }
        if (run >= ${least}) {
          count += run; x += run * (column - (run + 1) / 2); y += run * row;
        }
        run = 0;
      }
    }
    return { share: count / (width * height), at: [Math.round(x / count), Math.round(y / count)] };
  })()`);
};
const GREEN = "(r, g, b) => g > 110 && g > 1.4 * r && g > 1.4 * b";
const RED = "(r, g, b) => r > 120 && r > 2 * g && r > 2 * b";
const WHITE = "(r, g, b) => r > 200 && g > 200 && b > 180";
const sounds = () => page.eval(`[...document.querySelectorAll("#playback video")].map((it) =>
  ({ volume: it.muted ? 0 : it.volume, width: it.videoWidth, time: it.currentTime }))`);
try {
  const server = run("target/debug/beamspeak-server", [
    `127.0.0.1:${PORT}`, `--tower=${tower}`, "--web-dir", "target/web", "--web-addr", `127.0.0.1:${WEB}`,
  ]);
  await until("the server", () => server.log.includes("web client"));
  const mate = run("target/debug/examples/probe", [
    url, "--seconds", "300", "--channel", "tower", "--at", "3,2", "--hz", "0", "--share", "--watch",
  ]);
  if (process.env.CHROME) {
    const { launch } = await import("./chrome.mjs");
    browser = await launch(process.env.CHROME, [
      "--window-size=1366,768", "--enable-unsafe-swiftshader",
      "--use-fake-device-for-media-stream", "--use-fake-ui-for-media-stream",
    ]);
  } else {
    const { launch } = await import("./firefox.mjs");
    browser = await launch(DRIVER, {
      "media.navigator.streams.fake": true,
      "media.navigator.permission.disabled": true,
      "media.autoplay.default": 0,
      "webgl.force-enabled": true,
    });
  }
  page = await browser.page(`http://127.0.0.1:${WEB}/tower.html?server=${encodeURIComponent(url)}`);
  await until("the tower", () => page.eval(`document.getElementById("problem")?.hidden`), 60);
  await until("arrival", () => /^joined/m.test(mate.log), 60);
  await page.eval(fakeScreen);
  await page.eval(`document.getElementById("tower").focus()`);
  await sleep(2000);
  assert.ok((await look(GREEN)).share < 0.01, "nothing is shown before voice");
  await page.keys("v");

  // People arrive anywhere in the lift, but nothing else there is this wide.
  const offer = await until("the offer", async () => {
    const it = await look(WHITE, [0, 0.3, 1, 0.7], 45);
    return it.share > 0 && it;
  }, 40);
  await shot("offer");
  assert.equal((await sounds()).length, 0);
  assert.ok((await look(GREEN)).share < 0.01, "nobody watches without being asked");
  await page.drag(offer.at, offer.at);
  const small = await until("the picture", async () => {
    const it = await look(GREEN);
    return it.share > 0.005 && it;
  }, 30);
  await shot("watch");
  const [near] = await until("its sound", async () => {
    const it = await sounds();
    return it[0]?.volume > 0.2 && it;
  });
  assert.equal(near.width, 1280);
  step("whoever shares has a screen, which shows what they share if asked to");

  await page.drag(small.at, small.at);
  await until("a full window", async () => (await look(GREEN)).share > 0.6, 10);
  await shot("filled");
  await page.keys("Escape");
  await until("the tower again", async () => (await look(GREEN)).share < 0.2, 10);
  step("another click fills the window with it");

  await page.keys("g");
  await until("a view of it", () => /sees \d+ 1600x900 2\d\d,\d+,\d+/.test(mate.log) || /sees \d+ 1\d+x\d+ (1[6-9]|2)\d+,\d+,\d+/.test(mate.log), 40);
  await until("a preview", async () => (await look(RED, [0, 0, 0.3, 0.6])).share > 0.005, 20);
  await shot("own");
  // A copy would go on capturing after the end.
  const isSame = `[...document.querySelectorAll("#playback video")].some((it) => it.srcObject === window.pretend.stream && it.currentTime > 1)`;
  await until("the very same stream to play", () => page.eval(isSame), 10);
  await page.eval(`window.pretend.end()`);
  await until("no preview", async () => (await look(RED, [0, 0, 0.3, 0.6])).share < 0.001, 20);
  assert.equal(await page.eval(`window.pretend.stream.getTracks().every((it) => it.readyState === "ended")`), true);
  step("the user shares, sees that, and stops");

  await page.hold("a");
  const [away] = await until("less sound", async () => {
    const it = await sounds();
    return it[0]?.volume < near.volume / 2 && it;
  }, 40);
  await page.release("a");
  await shot("away");
  assert.ok(away.time > near.time);
  step("the sound of a share fades with distance");
  console.log("PASS");
} catch (error) {
  console.error(error);
  if (page) {
    console.error(await sounds().catch(() => ""));
    await shot("failed").catch(() => {});
  }
  process.exitCode = 1;
} finally {
  await browser?.close();
  for (const child of children) child.kill();
  rmSync(work, { recursive: true, force: true });
}
process.exit();
