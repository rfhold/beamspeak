// The separate review example, with the real web client and a simulated microphone.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { existsSync, readFileSync, statSync } from "node:fs";
import { launch, until } from "./firefox.mjs";

const child = spawn("target/debug/examples/review", ["--seconds", "180"], {
  stdio: ["ignore", "pipe", "inherit"],
});
let log = "";
child.stdout.on("data", (chunk) => (log += chunk));
const exited = new Promise((resolve, reject) => {
  child.once("error", reject);
  child.once("exit", resolve);
});
let firefox, second, file;
try {
  await until("review example", () => {
    if (child.exitCode !== null) throw new Error("review service exited early");
    return log.includes("Synthetic accounts only.");
  });
  const server = log.match(/Server: (\S+)/)[1];
  const web = log.match(/Browser: (\S+)/)[1];
  const accounts = log.match(/Accounts: (\S+)/)[1];
  file = log.match(/Review code file: (.+)/)[1];
  assert.equal(statSync(file).mode & 0o077, 0);
  const code = readFileSync(file, "utf8").trim();
  assert.ok(code.length === 32 && !log.includes(code));

  firefox = await launch(18917, {
    "media.navigator.streams.fake": true,
    "media.navigator.permission.disabled": true,
    "media.autoplay.default": 0,
  });
  let page = await firefox.page(web);
  const wait = (what, test, seconds) => until(what, () => page.eval(test).catch(() => false), seconds);
  const click = (selector) => page.eval(`void document.querySelector(${JSON.stringify(selector)}).click()`);
  const type = async (selector, text) => {
    await page.eval(`void document.querySelector(${JSON.stringify(selector)}).focus()`);
    await page.selectAll();
    await page.keys(text, "Enter");
  };
  const signIn = async () => {
    await wait("review code field", `location.origin + "/" === "${accounts}" && !!document.querySelector("#code")`);
    await type("#code", code);
  };
  const connect = async () => {
    await wait("web client", `document.activeElement?.id === "server"`);
    await type("#server", server);
    await signIn();
    await wait("signed in", `document.getElementById("status")?.textContent === "Connected"`);
    assert.equal(await page.eval("location.hash"), "");
    assert.equal(await page.eval(`document.querySelector("#members").hidden`), true);
    assert.equal(await page.eval(`document.querySelector("#chat").hidden`), true, "nobody is put into a channel");
  };
  const lobby = async (text = "Welcome!") => {
    await wait("lobby", `!!document.querySelector('#channels [data-channel="lobby"]')`);
    await click('#channels [data-channel="lobby"]');
    await visible(text);
  };
  const listed = (name) => `[...document.querySelectorAll("#contact-lists li")]
    .find((it) => it.querySelector("strong")?.textContent.replace("@", "") === "${name}")`;
  // Clients ask the account service for news every 30 seconds.
  const accept = async () => {
    await click("#home");
    const button = `${listed("Robin")}?.querySelector('[data-action="ask"]')`;
    await until("Robin's request", () => page.eval(`!!${button}`).catch(() => false), 45);
    await page.eval(`void ${button}.click()`);
  };
  const visible = (text) => wait(text, `document.body.innerText.includes(${JSON.stringify(text)})`);
  const direct = (name) => `[...document.querySelectorAll("#directs button")].find(b => b.title === "${name}")`;
  const pick = async (button, label) => {
    await page.eval(`void ${button}.click()`);
    const item = `[...document.querySelectorAll("#actions:not([hidden]) li")].find(it => it.textContent === "${label}")`;
    await wait(label, `!!${item}`);
    await page.eval(`void ${item}.click()`);
  };
  await connect();
  await lobby();
  await type("#text", "filtertest");
  await visible("does not allow one of those words");
  await type("#text", "Hello lobby");
  await visible("Hello lobby");
  console.log("ok - signed in without a passkey and checked the lobby filter");

  const open = async () => {
    await accept();
    await wait("test conversation", `!!${direct("Robin")}`, 45);
    await page.eval(`void ${direct("Robin")}.click()`);
    await visible("End-to-end encrypted");
    await visible("This is a test conversation.");
  };
  await open();
  await type("#text", "Hello from a test");
  await visible("I received your message.");
  // Firefox excludes loopback media. The native example test checks the audio.
  await click("#call");
  await visible("Hang up");
  await wait("both in voice", `document.querySelector("#people").innerText.includes("In voice · 2")`);
  await click("#call");
  await wait("call ended", `document.querySelector("#call").textContent === "Call"`);
  console.log("ok - Robin received a private message and answered the call");

  await page.eval(`void (window.confirm = () => true, window.prompt = () => "test report")`);
  const reply = `[...document.querySelectorAll(".log:not([hidden]) .row")].find(r =>
    r.textContent.includes("I received your message.")).querySelector("button.more")`;
  await pick(reply, "Report");
  await visible("Reported to the owners");
  await wait("report conversation", `!!${direct("Moderator")}`);
  await page.eval(`void ${direct("Moderator")}.click()`);
  await visible("test report");
  await visible("I received your message.");
  await lobby();
  await pick(`[...document.querySelectorAll(".log:not([hidden]) .row")].find((it) =>
    it.textContent.includes("Welcome!")).querySelector("button.more")`, "Block");
  await click("#home");
  const unblock = `${listed("Robin")}?.querySelector('[data-action="unblock"]')`;
  await wait("Robin among the blocked", `!!${unblock}`);
  await page.eval(`void ${unblock}.click()`);
  await wait("unblocked", `!${unblock}`);
  await lobby("Hello lobby");
  console.log("ok - a separate owner received the report, block and unblock worked");

  // Leave the original client in the lobby with a pass for the deleted account.
  const old = page;
  page = await firefox.page(`${accounts}#delete`);
  await signIn();
  await wait("confirmation", `!document.querySelector("#deletion").hidden`);
  await type("#confirmation", "Reviewer");
  await visible("The test account is gone");
  second = await launch(18918, {});
  page = await second.page(web);
  await connect();
  await open();
  assert.equal(await page.eval(`document.body.innerText.includes("Hello from a test")`), false);
  await type("#text", "Another test");
  await visible("I received your message.");
  assert.equal(await old.text("status"), "Connected");
  console.log("ok - deletion followed by a new account with the same review code");
} finally {
  child.kill("SIGINT");
  const status = await exited;
  await second?.close();
  await firefox?.close();
  assert.equal(status, 0);
  if (file) assert.equal(existsSync(file), false);
}
console.log("PASS");
