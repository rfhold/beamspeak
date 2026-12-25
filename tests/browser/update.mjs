// The installed web client: it opens without a server, fetches a new version
// in the background and asks before using it. Run through
// scripts/test-browser.sh.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { cpSync, mkdtempSync, readFileSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { launch, until } from "./firefox.mjs";

const folder = mkdtempSync(join(tmpdir(), "beamspeak-update-"));
const site = join(folder, "web");
const step = (name) => console.log(`ok - ${name}`);
const read = (name) => readFileSync(join(site, name), "utf8");
const write = (name, text) => {
  writeFileSync(join(site, name), text);
  // That is what the server would send.
  rmSync(join(site, `${name}.gz`), { force: true });
};
const release = (color, listed = true) => {
  const style = `${read("style.css")}\n:root { --release: ${color}; }\n`;
  write("style.css", style);
  const hash = createHash("sha256").update(style).digest("hex");
  const entry = `"style.css":["${listed ? hash : "0".repeat(64)}",${Buffer.byteLength(style)}]`;
  const worker = read("sw.js");
  assert.match(worker, /"style\.css":\["[0-9a-f]{64}",\d+\]/);
  write("sw.js", worker.replace(/"style\.css":\["[0-9a-f]{64}",\d+\]/, entry));
};

let firefox, server;
try {
  cpSync("target/web", site, { recursive: true });
  const serve = async () => {
    server = spawn("target/debug/beamspeak-server",
      ["127.0.0.1:18870", "--web-dir", site, "--web-addr", "127.0.0.1:18871"], { stdio: ["ignore", "pipe", "inherit"] });
    let log = "";
    server.stdout.on("data", (chunk) => (log += chunk));
    await until("server", () => log.includes("web client"));
  };
  await serve();
  firefox = await launch(18872, {});
  const page = await firefox.page("http://127.0.0.1:18871/");
  const holds = (what, expression) => until(what, () => page.eval(expression).catch(() => false));
  const form = () => holds("form", `document.activeElement?.id === "server"`);
  const color = `getComputedStyle(document.documentElement).getPropertyValue("--release").trim()`;
  const active = `navigator.serviceWorker.getRegistration().then((it) => it?.active?.state === "activated")`;
  const kept = `caches.open("beamspeak").then((it) => it.keys()).then((it) => it.map((each) => new URL(each.url).pathname))`;
  await form();
  await holds("worker", active);
  assert.equal(await page.eval(`document.getElementById("update").hidden`), true, "nothing to say the first time");
  assert.equal(await page.eval(`${kept}.then((it) => it.some((path) => path.includes("spatial")))`), false);
  assert.equal(await page.eval(`fetch("manifest.json").then((it) => it.json()).then((it) => it.display)`), "standalone");

  server.kill();
  await page.reload();
  await form();
  step("the client opens without a server");

  await serve();
  release("one");
  await page.reload();
  await holds("the offer", `!document.querySelector("#update .primary").hidden && !document.getElementById("update").hidden`);
  assert.equal(await page.eval(color), "", "the old version goes on until then");
  if (process.env.SHOTS) {
    writeFileSync(join(process.env.SHOTS, "web-update.png"), Buffer.from(await page.screenshot(), "base64"));
    await page.eval(`(() => {
      const box = document.getElementById("update");
      box.querySelector("span").textContent = "Downloading a new version";
      box.querySelector("i").hidden = false;
      box.querySelector("i").style.setProperty("--done", 0.4);
      box.querySelectorAll("button").forEach((it) => (it.hidden = true));
    })()`);
    writeFileSync(join(process.env.SHOTS, "web-downloading.png"), Buffer.from(await page.screenshot(), "base64"));
    await page.reload();
    await holds("the offer again", `!document.querySelector("#update .primary").hidden && !document.getElementById("update").hidden`);
  }
  await page.eval(`void document.querySelector("#update .primary").click()`);
  await holds("the new version", `${color} === "one"`);
  await form();
  assert.equal(await page.eval(`${kept}.then((it) => it.filter((path) => path === "/style.css").length)`), 1);
  step("a new version comes in the background, and is used when the user says so");

  release("two", false);
  await page.reload();
  await form();
  await page.eval(`navigator.serviceWorker.getRegistration().then((it) => it.update()).catch(() => {})`);
  await holds("the end of it", `navigator.serviceWorker.getRegistration().then((it) => !it.installing && !it.waiting)`);
  assert.equal(await page.eval(color), "one");
  assert.equal(await page.eval(`document.getElementById("update").hidden`), true);
  step("a mix of versions is never used");
  console.log("PASS");
} catch (error) {
  console.error(error);
  process.exitCode = 1;
} finally {
  await firefox?.close();
  server?.kill();
  rmSync(folder, { recursive: true, force: true });
}
process.exit();
