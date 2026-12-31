// Accounts with passkeys, in Firefox with a pretend security key: signing in
// from the web client and from a native one, invites, and signing out. Run
// through scripts/test-browser.sh.
import assert from "node:assert/strict";
import { execFileSync, spawn } from "node:child_process";
import { createHash } from "node:crypto";
import { chmodSync, existsSync, mkdtempSync, readFileSync, readdirSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { launch, sleep, until } from "./firefox.mjs";
import { contains, stored } from "./stored.mjs";

const [PRIVATE, PRIVATE_WEB, PUBLIC, PUBLIC_WEB, ACCOUNTS] = [18820, 18821, 18822, 18823, 18824];
// Apart from the others, as each takes three ports in a row.
const [FRIEND, FRIEND_WEB] = [18830, 18835];
const accounts = `http://localhost:${ACCOUNTS}`;
const url = (port) => `ws://127.0.0.1:${port}`;
const web = (port) => `http://127.0.0.1:${port}/`;
const folder = mkdtempSync(join(tmpdir(), "beamspeak-accounts-"));
const children = [];
const step = (name) => console.log(`ok - ${name}`);

const newDevice = (page) => page.eval(`new Promise((resolve, reject) => {
  localStorage.clear();
  const request = indexedDB.deleteDatabase("beamspeak.identity");
  request.onsuccess = () => resolve(true);
  request.onerror = () => reject(request.error);
})`);

function run(program, args, env = {}) {
  const options = { stdio: ["ignore", "pipe", "inherit"], env: { ...process.env, ...env } };
  const child = spawn(program, args, options);
  children.push(child);
  const running = { log: "" };
  child.stdout.on("data", (chunk) => (running.log += chunk));
  return running;
}
const manage = (...args) =>
  execFileSync("target/debug/beamspeak-accounts", ["--data", folder, ...args], { encoding: "utf8" });

const FAKE_MIC_HZ = 1000;
const ready = (page) =>
  until("form", () => page.eval(`document.activeElement?.id === "server"`));
// These also wait for the page on which it will be true.
const holds = (what, page, expression, seconds) =>
  until(what, () => page.eval(expression).catch(() => false), seconds);
// Clients ask the account service for news this often, and a little more.
const NEWS = 45;
const status = (page, wanted) =>
  holds(`"${wanted}"`, page, `document.getElementById("status")?.textContent === ${JSON.stringify(wanted)}`);
const connect = async (page, address) => {
  await ready(page);
  await page.selectAll();
  await page.keys(address, "Enter");
};
const shows = (page, id) =>
  holds(id, page, `!(document.getElementById(${JSON.stringify(id)})?.hidden ?? true)`);
const press = (page, id) => page.eval(`void document.getElementById(${JSON.stringify(id)}).click()`);
const label = (page, id, text) =>
  holds(text, page, `document.getElementById("${id}")?.textContent === ${JSON.stringify(text)}`);
const openChannel = async (page, name) => {
  const button = `document.querySelector('#channels [data-channel="${name}"]')`;
  await holds(`#${name}`, page, `!!${button}`);
  await page.eval(`void ${button}.click()`);
  await holds(`#${name}`, page, `!document.getElementById("chat").hidden && document.getElementById("title").textContent === "${name}"`);
};
const lobby = (page) => openChannel(page, "lobby");
// On the page of the account service.
const enter = async (page, name) => {
  await shows(page, "start");
  await page.eval(`(() => {
    const input = document.getElementById("name");
    input.value = ${JSON.stringify(name)};
    input.dispatchEvent(new Event("input"));
  })()`);
};
const signIn = async (page, name = "") => {
  await enter(page, name);
  await label(page, "go", name ? `Sign in as @${name}` : "Sign in with a passkey");
  await press(page, "go");
};
const signUp = async (page, name) => {
  await enter(page, name);
  await label(page, "go", `Create account @${name}`);
  await press(page, "go");
};
const trouble = (page, text) =>
  holds(text, page, `document.body.textContent.includes(${JSON.stringify(text)})`);

let firefox;
const pages = {};
try {
  const issuer = manage("public-key").trim();
  const service = run("target/debug/beamspeak-accounts", [
    "--data", folder, "serve", `127.0.0.1:${ACCOUNTS}`, "--url", accounts, "--domain", "localhost",
    "--server", url(PRIVATE), "--server", url(PUBLIC), "--server", url(FRIEND),
  ]);
  const serve = (port, webPort, ...options) =>
    run("target/debug/beamspeak-server", [
      `127.0.0.1:${port}`, "--web-dir", "target/web", "--web-addr", `127.0.0.1:${webPort}`,
      "--trust-issuer", issuer, "--accounts", accounts, ...options,
    ]);
  const filesFolder = join(folder, "files");
  const hidden = serve(
    PRIVATE, PRIVATE_WEB, "--store", join(folder, "private.sqlite"), "--members", "--tower",
    "--gateway-port", "18827", "--files-dir", filesFolder,
  );
  const friend = serve(
    FRIEND, FRIEND_WEB, "--store", join(folder, "friend.sqlite"), "--members", "--trust-gateway", url(PRIVATE),
  );
  const open = serve(PUBLIC, PUBLIC_WEB, "--video-port", "18829");
  await until("servers", () =>
    service.log && [hidden, open, friend].every((it) => it.log.includes("web client")));
  const claim = hidden.log.match(/become the owner: (\S+)/)[1];

  firefox = await launch(18825, {
    "media.navigator.streams.fake": true,
    "media.navigator.audio.fake_frequency": FAKE_MIC_HZ,
    "media.navigator.permission.disabled": true,
    "media.autoplay.default": 0,
    "webgl.force-enabled": true,
  }, { passkeys: true });
  const page = (pages.page = await firefox.page(web(PRIVATE_WEB)));
  await connect(page, claim);
  await enter(page, "Ann B");
  await press(page, "go");
  await trouble(page, "2 to 32 letters");
  await signUp(page, "Ann");
  await status(page, "Connected");
  assert.equal(await page.eval("location.hash"), "", "the code leaves the address bar");
  await shows(page, "members");
  step("a new account becomes the owner, with the link that the server printed");

  await lobby(page);
  await press(page, "voice");
  await shows(page, "mute");
  await page.reload();
  await status(page, "Connected");
  await label(page, "title", "lobby");
  await label(page, "voice", "Join voice");
  assert.equal(await page.eval(`document.getElementById("mute").hidden`), true);
  assert.equal(await page.eval(`localStorage.getItem("beamspeak.room")`), `${url(PRIVATE)}\nlobby`);
  step("a reload returns to the channel quietly, without voice or another passkey");
  const marker = await page.eval(`localStorage.getItem("beamspeak.identity")`);
  assert.match(marker, /^protected-v1:/);
  await page.eval(`localStorage.setItem("beamspeak.identity", "protected-v1:damaged")`);
  await page.reload();
  await shows(page, "recovery");
  assert.equal(await page.eval(`localStorage.getItem("beamspeak.identity")`), "protected-v1:damaged");
  await page.eval(`localStorage.setItem("beamspeak.identity", ${JSON.stringify(marker)})`);
  await press(page, "retry");
  await status(page, "Connected");
  await label(page, "title", "lobby");
  step("a conflicting device marker blocks return and retry keeps the original key");
  await press(page, "leave");
  await page.reload();
  await ready(page);
  assert.equal(await page.eval(`localStorage.getItem("beamspeak.room")`), null);
  assert.equal(await page.eval(`document.querySelector("#recent option").value`), url(PRIVATE));
  step("Leave cancels automatic return and keeps only the server address in recents");
  await connect(page, url(PUBLIC));
  await status(page, "Connected");
  await page.navigate(`${web(PRIVATE_WEB)}?server=${encodeURIComponent(url(PRIVATE))}`);
  await status(page, "Connected");
  await holds("the explicit server", page, `localStorage.getItem("beamspeak.room") === "${url(PRIVATE)}\\n"`);
  step("an explicit destination overrides the previous server");
  step("the account works on both servers, without signing in again");

  await newDevice(page);
  await page.reload();
  await connect(page, url(PRIVATE));
  await signIn(page, "Ann");
  await status(page, "Connected");
  await shows(page, "members");

  const type = async (address) => {
    await press(page, "leave");
    await page.reload();
    await ready(page);
    await page.selectAll();
    // Leaving the field has the page ask the server.
    await page.keys(address, "Tab");
  };
  const alias = () => page.eval(`!document.getElementById("alias").hidden`);
  await type(url(PRIVATE));
  await label(page, "destination", `Connect to 127.0.0.1:${PRIVATE} as @Ann?`);
  await label(page, "enter", "Connect");
  assert.equal(await alias(), false, "the account has a name");
  if (process.env.SHOTS) {
    writeFileSync(join(process.env.SHOTS, "web-signed-in.png"), Buffer.from(await page.screenshot(), "base64"));
  }
  await newDevice(page);
  await type(url(PRIVATE));
  await label(page, "enter", "Sign in");
  if (process.env.SHOTS) {
    writeFileSync(join(process.env.SHOTS, "web-signed-out.png"), Buffer.from(await page.screenshot(), "base64"));
  }
  await press(page, "enter");
  await enter(page, "Annn");
  await label(page, "go", "Create account @Annn");
  if (process.env.SHOTS) {
    writeFileSync(join(process.env.SHOTS, "account-new.png"), Buffer.from(await page.screenshot(), "base64"));
  }
  await signIn(page, "Ann");
  await status(page, "Connected");
  step("the first page knows whether to sign in or only to connect");
  step("another device needs the passkey, but no invite");

  // Stands in for the user's browser, by writing down what it should open.
  const opened = join(folder, "opened");
  const fake = join(folder, "xdg-open");
  writeFileSync(fake, `#!/bin/sh\nprintf %s "$1" >"${opened}.new" && mv "${opened}.new" "${opened}"\n`);
  chmodSync(fake, 0o755);
  const native = run(
    "target/debug/examples/probe",
    [url(PUBLIC), "--seconds", "300", "--sign-in"],
    { PATH: `${folder}:${process.env.PATH}` },
  );
  await until("native client to open a browser", () => existsSync(opened));
  const browser = (pages.browser = await firefox.page(readFileSync(opened, "utf8")));
  await shows(browser, "start");
  assert.match(await browser.text("purpose"), /Desktop/);
  await signIn(browser);
  await until("native client", () => native.log.includes("status connected"));
  await trouble(browser, "go back to BeamSpeak");
  step("a native client signs in through the browser");

  const lure = `${accounts}/#key=${"ab".repeat(32)}&return=${encodeURIComponent("https://evil.example/?code=")}`;
  await browser.navigate("about:blank");
  await browser.navigate(lure);
  await signIn(browser);
  await trouble(browser, "BeamSpeak did not ask for this");
  step("codes go only to BeamSpeak");

  await browser.navigate("about:blank");
  await browser.navigate(`${accounts}/#key=${"ab".repeat(32)}&return=${encodeURIComponent("io.beamspeak:/signed-in?code=")}`);
  await signIn(browser);
  await shows(browser, "done");
  assert.match(
    await browser.eval(`document.getElementById("back").hidden ? "" : document.getElementById("back").href`),
    /^io\.beamspeak:\/signed-in\?code=\w+$/,
  );
  step("signing in leads back to the phone apps");

  await browser.navigate("about:blank");
  await browser.navigate(accounts);
  await signIn(browser);
  await shows(browser, "account");
  assert.equal(await browser.text("who"), "Ann");
  for (const name of ["Anna", "Ann"]) {
    await press(browser, "change-name");
    await shows(browser, "naming");
    await browser.eval(`void (document.getElementById("new-name").value = "${name}")`);
    await browser.eval(`document.getElementById("rename").requestSubmit()`);
    await shows(browser, "account");
    await until("the new name", async () => (await browser.text("who")) === name);
  }
  assert.equal(await browser.count("#devices li"), 4);
  await browser.eval(`void (window.confirm = () => true)`);
  await browser.eval(`void [...document.querySelectorAll("#devices li button")].forEach((it, i) => i === 2 && it.click())`);
  await until("one less", async () => (await browser.count("#devices li")) === 3);
  await page.reload();
  await shows(page, "notice");
  await shows(page, "sign-in");
  assert.equal(await page.eval(`localStorage.getItem("beamspeak.room")`), null);
  await press(page, "sign-in");
  await shows(page, "start");
  step("a device can be signed out");

  await browser.activate();
  await press(browser, "add-device");
  await until("QR code", async () => (await browser.count("#picture svg path")) > 0);
  const addition = await browser.eval(`document.getElementById("link").value`);
  await firefox.newKey();
  await browser.navigate("about:blank");
  await browser.navigate(addition);
  await shows(browser, "start");
  await press(browser, "go");
  await shows(browser, "account");
  assert.equal(await browser.text("who"), "Ann");
  assert.equal(await browser.count("#passkeys li"), 2);
  assert.equal(await browser.count("#servers a"), 0, "none has https here");
  step("a link lets another device make a passkey for the account");

  const recovery = manage("recover", "Ann", "--url", accounts).match(/http\S+/)[0];
  await browser.navigate("about:blank");
  await browser.navigate(recovery);
  await shows(browser, "start");
  await press(browser, "go");
  await trouble(browser, "already has a passkey");
  await firefox.newKey();
  await press(browser, "go");
  await shows(browser, "account");
  assert.equal(await browser.count("#passkeys li"), 3);
  step("a recovery link gives the account another passkey");

  await page.activate();
  await signIn(page);
  await status(page, "Connected");
  await shows(page, "members");
  await press(page, "members");
  await press(page, "invite");
  const invite = await until("invite", () => page.eval(`document.getElementById("link").value`));
  await newDevice(page);
  await page.navigate(`${web(PRIVATE_WEB)}tower.html?server=${encodeURIComponent(url(PRIVATE))}`);
  await signIn(page);
  await until("the tower", () => page.eval("location.pathname").then((it) => it === "/tower.html"));
  await holds("code to be used", page, `sessionStorage.getItem("beamspeak.sign-in") === null`);
  await sleep(3000);
  await page.navigate(web(PRIVATE_WEB));
  await status(page, "Connected");
  step("the 3D client leads to signing in, and back");

  const fill = (id, value) =>
    page.eval(`void (document.getElementById("${id}").value = ${JSON.stringify(value)})`);
  const submit = (id) => page.eval(`document.getElementById("${id}").requestSubmit()`);
  const visible = (id) => page.eval(`!document.getElementById("${id}").hidden`);
  const go = (index) => page.eval(`void document.querySelectorAll("#strip button")[${index}].click()`);
  assert.equal(await visible("strip"), false);
  await press(page, "manage-servers");
  await fill("new-name", "Friend");
  await fill("new-server", url(PRIVATE));
  await submit("add-server");
  assert.match(await page.text("servers-problem"), /already there/);
  await fill("new-server", url(FRIEND));
  await submit("add-server");
  await until("the new server", async () => (await page.count("#strip button")) === 2);
  assert.match(stored(join(folder, "private.sqlite"), "object.tower.layout"), /Friend/);
  await go(1);
  await shows(page, "redeem");
  assert.equal(await page.text("host"), "Friend");
  await fill("invite-link", friend.log.match(/become the owner: (\S+)/)[1]);
  await submit("redeem");
  await status(page, "Connected");
  await shows(page, "members");
  assert.equal(await visible("manage-servers"), false);
  step("owners add servers, and an invite is used through the home server");

  await go(0);
  await status(page, "Connected");
  assert.equal(await visible("chat"), false, "nobody is put into a channel");
  assert.equal(await visible("voice"), false);
  await lobby(page);
  await press(page, "voice");
  await shows(page, "mute");
  await go(1);
  await shows(page, "return");
  assert.match(await page.text("return"), /127.0.0.1:18820 #lobby/);
  await lobby(page);
  assert.match(await page.text("people"), /Nobody is in voice/);
  await press(page, "talk-here");
  await until("voice there", async () => /In voice/.test(await page.text("people")));
  assert.equal(await visible("return"), false);
  await go(0);
  await shows(page, "return");
  assert.match(await page.text("people"), /Nobody is in voice/);
  await press(page, "voice");
  await until("no voice", async () => !(await visible("mute")));
  step("voice stays where it is until it is moved");

  await page.eval(`void (window.confirm = () => true)`);
  await press(page, "manage-servers");
  await page.eval(`void document.querySelector('#server-list [data-action="remove"]').click()`);
  await until("no strip", async () => !(await visible("strip")));
  await press(page, "close-servers");
  step("a removed server is gone from the list");

  const logged = () => page.text("logs");
  const choose = async (label) => {
    await holds("available retention options", page, `!document.querySelector("#keep button").disabled`);
    await page.eval(`(() => {
    document.querySelector("#keep button").click();
    [...document.querySelectorAll("#keep li")].find((it) => it.textContent === ${JSON.stringify(label)}).click();
    })()`);
  };
  const kept = () => page.eval(`document.querySelector("#keep button").textContent`);
  const again = async () => {
    await page.reload();
    await status(page, "Connected");
    await label(page, "title", "lobby");
    await shows(page, "keep");
  };
  await shows(page, "keep");
  assert.equal(await kept(), "Not kept");
  await fill("text", "soon gone");
  await submit("composer");
  await until("a message", async () => (await logged()).includes("soon gone"));
  await choose("Kept for good");
  await until("keeping", async () => (await kept()) === "Kept for good");
  for (let index = 100; index < 160; index++) {
    await fill("text", `kept ${index}`);
    await submit("composer");
  }
  await until("all of them", async () => (await logged()).includes("kept 159"));
  await again();
  await until("the latest", async () => (await logged()).includes("kept 159"));
  assert.doesNotMatch(await logged(), /soon gone|kept 100/);
  await page.eval(`void (document.querySelector(".log:not([hidden])").scrollTop = -1e6)`);
  await until("the first", async () => (await logged()).includes("kept 100"));
  assert.deepEqual(
    (await logged()).match(/kept \d+/g),
    Array.from({ length: 60 }, (_, index) => `kept ${index + 100}`),
  );
  step("channels keep messages, and older ones load on the way up");

  await page.eval(`(() => {
    window.vanished = [];
    const watched = ["keep", "managing", "members", "manage-servers"].map((id) => document.getElementById(id));
    new MutationObserver((changes) => {
      for (const { target } of changes) if (watched.includes(target) && target.hidden) vanished.push(target.id);
    }).observe(document.body, { subtree: true, attributes: true, attributeFilter: ["hidden"] });
  })()`);
  await fill("channel", "side");
  await submit("new-channel");
  await until("the other limit", async () => (await kept()) === "Not kept");
  await lobby(page);
  await until("the limit again", async () => (await kept()) === "Kept for good");
  assert.deepEqual(await page.eval("vanished"), []);
  await until("the server's word", () => page.eval(`!document.querySelector("#keep button").disabled`));
  await page.eval(`document.querySelector("#keep button").focus()`);
  await page.keys("ArrowDown");
  assert.equal(await page.eval("document.activeElement.textContent"), "Kept for good");
  await page.keys("ArrowUp");
  assert.equal(await page.eval("document.activeElement.textContent"), "Kept for 365 days");
  await page.keys("Escape");
  assert.equal(await page.eval(`document.querySelector("#keep ul").hidden`), true);
  assert.equal(await kept(), "Kept for good");
  step("controls stay while channels load, and the dropdown works with keys");

  await holds("personal shortcut", page, `!!document.querySelector('#channels [data-channel="side"][data-remembered]')`);
  await page.eval(`document.querySelector("#creation summary").click()`);
  await fill("created-name", "side");
  await page.eval(`document.querySelector("#created-private").checked = false`);
  await submit("create-channel");
  await holds("listed channel", page, `!!document.querySelector('#channels [data-channel="side"]:not([data-remembered])') && !document.querySelector("#creation").open`);
  assert.equal(await kept(), "Kept for good");
  step("an owner lists a shortcut without changing the channel in view");

  await page.eval(`void (window.confirm = () => false)`);
  await choose("Not kept");
  assert.equal(await kept(), "Kept for good");
  await page.eval(`void (window.confirm = () => true)`);
  await choose("Not kept");
  await until("no keeping", async () => (await kept()) === "Not kept");
  await again();
  await until("the server's word", () => page.eval(`!document.querySelector("#keep button").disabled`));
  await sleep(500);
  assert.doesNotMatch(await logged(), /kept 1/);
  step("an owner deletes what a channel has kept");

  // Before Bob comes, as Firefox would ask whose passkey to use.
  // As a program would that knows only the address of the server.
  const mcp = `${web(PRIVATE)}mcp`;
  const json = async (response) => ({ status: response.status, body: await response.json().catch(() => null) });
  const refused = await fetch(mcp, { method: "POST", body: "{}" });
  assert.equal(refused.status, 401);
  const described = refused.headers.get("www-authenticate").match(/resource_metadata="([^"]+)"/)[1];
  const { body: resource } = await json(await fetch(described));
  assert.equal(resource.resource, mcp);
  const [issuerUrl] = resource.authorization_servers;
  const { body: oauth } = await json(await fetch(`${issuerUrl}/.well-known/oauth-authorization-server`));
  assert.equal(oauth.issuer, issuerUrl);
  assert.equal(oauth.client_id_metadata_document_supported, true);
  const callback = "http://127.0.0.1:18839/callback";
  const { status: registered, body: app } = await json(await fetch(oauth.registration_endpoint, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify({ client_name: "Test Agent (x)", redirect_uris: ["http://127.0.0.1/callback"] }),
  }));
  assert.equal(registered, 201);
  const verifier = "v".repeat(50);
  const authorize = (changes = {}) => `${oauth.authorization_endpoint}?${new URLSearchParams({
    response_type: "code", client_id: app.client_id, redirect_uri: callback, resource: mcp, state: "s 1",
    code_challenge: createHash("sha256").update(verifier).digest("base64url"), code_challenge_method: "S256", ...changes,
  })}`;
  for (const changes of [
    { redirect_uri: "https://evil.example/" }, { resource: "https://evil.example/mcp" },
    { code_challenge_method: "plain" }, { client_id: "made-up" },
  ]) {
    assert.equal((await fetch(authorize(changes), { redirect: "manual" })).status, 400);
  }
  const token = async (fields) => json(await fetch(oauth.token_endpoint, { method: "POST", body: new URLSearchParams(fields) }));
  const back = async () => {
    await until("the way back", async () => (await browser.eval("location.href").catch(() => "")).startsWith(callback)
      || (await browser.eval("document.documentURI").catch(() => "")).includes("18839"));
    const uri = await browser.eval("document.documentURI");
    const nested = new URL(uri).searchParams.get("u");
    return new URL(uri.startsWith("about:") ? nested : uri).searchParams;
  };
  await browser.activate();
  await browser.navigate("about:blank");
  await browser.navigate(authorize());
  await signIn(browser);
  await shows(browser, "consent");
  assert.match(await browser.text("consent"), /Test Agent \(x\) wants access to 127\.0\.0\.1/);
  assert.match(await browser.text("consent"), /write as any of your agents/);
  assert.equal(await browser.text("owner"), "@Ann/");
  assert.equal(await browser.eval(`document.getElementById("agent").value`), "test-agent");
  await browser.eval(`void (document.getElementById("agent").value = "Scout")`);
  await browser.eval(`document.getElementById("allow").requestSubmit()`);
  const answer = await back();
  assert.equal(answer.get("state"), "s 1");
  assert.equal(answer.get("iss"), issuerUrl);
  const exchange = {
    grant_type: "authorization_code", code: answer.get("code"), redirect_uri: callback,
    client_id: app.client_id, code_verifier: verifier, resource: mcp,
  };
  const { status: granted, body: tokens } = await token(exchange);
  assert.equal(granted, 200, JSON.stringify(tokens));
  assert.equal((await token(exchange)).body.error, "invalid_grant", "a code works once");
  const ask = (bearer, method, params = {}) => {
    const name = params.name ?? params.uri;
    return fetch(mcp, {
      method: "POST",
      headers: {
        authorization: `Bearer ${bearer}`, "content-type": "application/json",
        accept: "application/json, text/event-stream",
        "mcp-protocol-version": "2026-07-28", "mcp-method": method, ...(name ? { "mcp-name": name } : {}),
      },
      body: JSON.stringify({
        jsonrpc: "2.0", id: 1, method,
        params: {
          ...params,
          _meta: { "io.modelcontextprotocol/protocolVersion": "2026-07-28", "io.modelcontextprotocol/clientCapabilities": {} },
        },
      }),
    }).then(json);
  };
  const me = await ask(tokens.access_token, "resources/read", { uri: "beamspeak://me" });
  assert.equal(JSON.parse(me.body.result.contents[0].text).handle, "@Ann/scout");
  const said = await ask(tokens.access_token, "tools/call", {
    name: "send_message", arguments: { channel: "lobby", text: "I am an agent" },
  });
  assert.equal(said.body.result.isError, false);
  await page.activate();
  await trouble(page, "I am an agent");
  step("an agent signs in on the web with a passkey, and speaks");

  const agentSays = async (channel, text) => {
    const { body } = await ask(tokens.access_token, "tools/call", { name: "send_message", arguments: { channel, text } });
    assert.equal(body.result.isError, false);
  };
  await agentSays("lobby", "look here, @Ann");
  await holds("the mention", page, `document.querySelector(".row.called .mention.you")?.textContent === "@Ann"`);
  await agentSays("side", "and here, @Ann");
  const mark = `document.querySelector('#channels [data-channel="side"]').parentElement.querySelector(".mark") !== null`;
  await holds("the mark", page, mark);
  if (process.env.SHOTS) {
    writeFileSync(join(process.env.SHOTS, "web-mentions.png"), Buffer.from(await page.screenshot(), "base64"));
  }
  await page.eval(`document.getElementById("text").focus()`);
  await page.keys("ask @an");
  await holds("suggestions", page, `!document.getElementById("mentions").hidden`);
  if (process.env.SHOTS) {
    writeFileSync(join(process.env.SHOTS, "web-suggestions.png"), Buffer.from(await page.screenshot(), "base64"));
  }
  await page.keys("Escape");
  assert.equal(await page.eval(`document.getElementById("mentions").hidden`), true);
  await page.keys("n/s");
  await holds("the agent", page, `document.querySelector('#mentions [aria-selected="true"]')?.dataset.handle === "Ann/scout"`);
  await page.keys("Enter");
  assert.equal(await page.eval(`document.getElementById("text").value`), "ask @Ann/scout ");
  await page.keys("now", "Enter");
  await holds("the mention of the agent", page, `[...document.querySelectorAll(".mention:not(.you)")].some((it) => it.textContent === "@Ann/scout")`);
  const { body: called } = await ask(tokens.access_token, "resources/read", { uri: "beamspeak://mentions" });
  assert.match(called.result.contents[0].text, /ask @Ann\/scout now/);
  await page.eval(`void document.querySelector('#channels [data-channel="side"]').click()`);
  await holds("no mark", page, `document.querySelector("#channels .mark") === null`);
  await lobby(page);
  step("mentions stand out, and are completed while typing");

  await page.eval(`(() => {
    document.getElementById("person").value = "@Ann/scout";
    document.getElementById("new-direct").requestSubmit();
  })()`);
  await label(page, "title", "Ann/scout");
  await label(page, "count", "Server can read messages");
  assert.equal(await page.eval(`document.getElementById("call").hidden`), true);
  await page.eval(`document.getElementById("text").focus()`);
  await page.keys("hello to the agent", "Enter");
  const chatStore = join(folder, "private.sqlite");
  await until("the agent's message", async () => contains(chatStore, "hello to the agent"));
  await lobby(page);
  step("conversations with agents disclose that the server reads messages");

  const refresh = (refresh_token) => token({ grant_type: "refresh_token", refresh_token, client_id: app.client_id });
  const renewed = await refresh(tokens.refresh_token);
  assert.equal(renewed.status, 200, JSON.stringify(renewed.body));
  assert.notEqual(renewed.body.refresh_token, tokens.refresh_token);
  const tools = (await ask(renewed.body.access_token, "tools/list")).body.result.tools;
  for (const name of ["send_message", "list_agents", "manage_agents", "enter_tower"]) {
    assert.ok(tools.some((tool) => tool.name === name), name);
  }
  const agentChannels = await ask(renewed.body.access_token, "resources/read", { uri: "beamspeak://channels" });
  assert.ok(JSON.parse(agentChannels.body.result.contents[0].text).channels.some((it) => it.channel === "side"));
  await browser.activate();
  await browser.navigate("about:blank");
  await browser.navigate(accounts);
  await signIn(browser);
  await shows(browser, "account");
  assert.equal(await browser.count("#agents li"), 1);
  await browser.eval(`void (window.confirm = () => true)`);
  await browser.eval(`void document.querySelector("#agents li button").click()`);
  await until("no agents", async () => (await browser.count("#agents li")) === 0);
  assert.equal((await refresh(renewed.body.refresh_token)).body.error, "invalid_grant");
  step("an agent renews its access until its person removes it");

  await browser.navigate("about:blank");
  await browser.navigate(authorize());
  await signIn(browser);
  await shows(browser, "consent");
  await press(browser, "deny");
  assert.equal((await back()).get("error"), "access_denied");
  step("a person can say no");

  // The port sets apart what the two pages store.
  const guest = (pages.guest = await firefox.page(web(PUBLIC_WEB)));
  await ready(guest);
  await newDevice(guest);
  await guest.reload();
  await ready(guest);
  await connect(guest, invite);
  await enter(guest, "ann");
  await label(guest, "go", "Sign in as @ann");
  await signUp(guest, "Bob");
  await status(guest, "Connected");
  assert.equal(await guest.eval(`document.getElementById("members").hidden`), true);
  step("an invited person makes an account and is let in");

  const shot = async (page, name) => {
    if (process.env.SHOTS) {
      writeFileSync(join(process.env.SHOTS, `${name}.png`), Buffer.from(await page.screenshot(), "base64"));
    }
  };
  const write = async (page, text) => {
    await page.activate();
    await holds("a place to write", page, `!document.getElementById("text").disabled`, NEWS);
    await page.eval(`document.getElementById("text").focus()`);
    await page.keys(text, "Enter");
  };
  const direct = (name) => `[...document.querySelectorAll("#directs button")].find((it) => it.title === "${name}")`;
  const says = (page, text) => holds(text, page,
    `[...document.querySelectorAll(".log:not([hidden]) .body")].some((it) => it.textContent === ${JSON.stringify(text)})`);
  const calls = (page, text) => holds(text, page,
    `(({ hidden, disabled, textContent }) => !hidden && !disabled && textContent === "${text}")(document.getElementById("call"))`);
  // The microphone opens only for a page in front.
  const pressCall = async (page) => {
    await page.activate();
    await press(page, "call");
    await sleep(1500);
  };
  const hearsVoice = (page) => until("a voice", async () =>
    (await page.heard()).some(({ hz, db }) => Math.abs(hz - FAKE_MIC_HZ) < 15 && db > -60), 40);

  await page.activate();
  await page.eval(`(() => {
    document.getElementById("person").value = "@Bob";
    document.getElementById("new-direct").requestSubmit();
  })()`);
  await trouble(page, "not one of your contacts");
  await press(page, "home");
  await press(page, "show-link");
  const contactLink = await until("a contact link", () => page.eval(`document.getElementById("my-link").value`));
  await shot(page, "web-contacts-link");
  // A pretend device with only his passkey, as nobody could choose one.
  await firefox.newKey();
  await browser.activate();
  await browser.navigate("about:blank");
  await browser.navigate(manage("recover", "Bob", "--url", accounts).match(/http\S+/)[0]);
  await shows(browser, "start");
  await press(browser, "go");
  await shows(browser, "account");
  await browser.navigate("about:blank");
  await browser.navigate(contactLink);
  await shows(browser, "start");
  await holds("whose link it is", browser, `document.getElementById("purpose").textContent.includes("@Ann")`);
  await shot(browser, "account-contact");
  await signIn(browser);
  await shows(browser, "befriend");
  await shot(browser, "account-befriend");
  await press(browser, "ask");
  await shows(browser, "asked");
  const listed = (name) => `[...document.querySelectorAll("#contact-lists li")].find((it) => it.querySelector("strong")?.textContent.replace("@", "") === "${name}")`;
  const accept = async (page, name) => {
    await page.activate();
    await press(page, "home");
    await holds(`a request of ${name}`, page, `!!${listed(name)}?.querySelector('[data-action="ask"]')`, NEWS);
    await shot(page, "web-request");
    await page.eval(`void ${listed(name)}.querySelector('[data-action="ask"]').click()`);
    await holds(`${name} as a contact`, page, `!!${listed(name)}?.querySelector("[data-handle]")`);
  };
  await accept(page, "Bob");
  await shot(page, "web-contacts");
  await page.eval(`void ${listed("Bob")}.querySelector("[data-handle]").click()`);
  await label(page, "title", "Bob");
  step("two people become contacts through a link, and only then can write to each other");
  await label(page, "count", "End-to-end encrypted");
  await write(page, "just between us");
  await says(page, "just between us");
  await holds("something new", guest, `${direct("Ann")}?.className === "unread"`);
  assert.equal(await guest.eval(`document.body.textContent.includes("just between us")`), false);
  await shot(guest, "web-unread");
  await guest.eval(`void ${direct("Ann")}.click()`);
  await says(guest, "just between us");
  await label(guest, "count", "End-to-end encrypted");
  assert.equal(contains(chatStore, "just between us"), false);
  // Only what someone looks at counts as read.
  await guest.activate();
  await holds("nothing new", guest, `${direct("Ann")}?.className === ""`);
  await write(guest, "got it");
  await says(page, "got it");
  await page.activate();
  await holds("nothing new", page, `${direct("Bob")}?.className === ""`);
  await guest.navigate("about:blank");
  // Reopen the conversation on a new sender session with Bob offline.
  await page.reload();
  await label(page, "title", "lobby");
  await holds("nothing new after coming back", page, `${direct("Bob")}?.className === ""`);
  await page.eval(`void ${direct("Bob")}.click()`);
  await says(page, "got it");
  // Leave the conversation before the account service returns the keys.
  await page.eval(`(() => {
    const fetch = window.fetch.bind(window);
    window.fetch = async (...args) => {
      if (String(args[0]).endsWith("/api/keys")) {
        window.fetch = fetch;
        await new Promise(resolve => { window.releaseKeys = resolve; });
      }
      return fetch(...args);
    };
  })()`);
  await write(page, "see you soon @Bob");
  await holds("delayed key lookup", page, `typeof window.releaseKeys === "function"`);
  await lobby(page);
  await page.eval(`void window.releaseKeys()`);
  await guest.navigate(web(PUBLIC_WEB));
  await holds("new offline message", guest, `${direct("Ann")}?.className === "unread"`);
  await guest.eval(`void ${direct("Ann")}.click()`);
  await says(guest, "see you soon @Bob");
  await says(guest, "just between us");
  assert.equal(contains(chatStore, "see you soon"), false);
  await page.eval(`void ${direct("Bob")}.click()`);
  await says(page, "see you soon @Bob");
  step("two people read encrypted messages after a restart and offline delivery");

  await lobby(page);
  await page.eval(`(() => {
    document.getElementById("person").value = "@nobody-here";
    document.getElementById("new-direct").requestSubmit();
  })()`);
  await trouble(page, "@nobody-here is not one of your contacts");
  await page.eval(`(() => {
    document.getElementById("person").value = "@bob";
    document.getElementById("new-direct").requestSubmit();
  })()`);
  await label(page, "title", "Bob");
  await calls(page, "Call");
  await pressCall(page);
  await calls(page, "Hang up");
  await calls(guest, "Join call");
  await shot(guest, "web-ringing");
  await pressCall(guest);
  await hearsVoice(guest);
  await hearsVoice(page);
  await shot(page, "web-call");
  await lobby(page);
  await holds("the way back", page, `!document.getElementById("return").hidden && document.getElementById("return").textContent === "Bob"`);
  await page.resize(390, 760);
  await press(page, "return");
  await label(page, "title", "Bob");
  await calls(page, "Hang up");
  await shot(page, "web-call-phone");
  await page.resize(1080, 720);
  await pressCall(guest);
  await calls(guest, "Join call");
  await pressCall(page);
  await calls(guest, "Call");
  step("they call each other, and the call goes on in a channel");

  // Headless browsers show no notifications, so this only writes them down.
  await guest.activate();
  await guest.eval(`void (() => {
    window.notes = [];
    window.Notification = class {
      static permission = "granted";
      static requestPermission() { return Promise.resolve("granted"); }
      constructor(title, options) {
        Object.assign(this, { title, tag: options.tag, body: options.body, isOpen: true });
        window.notes.push(this);
      }
      close() { this.isOpen = false; }
    };
  })()`);
  const noted = (title) => `window.notes.findLast((it) => it.title.includes(${JSON.stringify(title)}))`;
  const notes = () => guest.eval("window.notes.length");
  const ringing = `!document.getElementById("calls").hidden && document.getElementById("calls").textContent.includes("Ann is calling")`;
  const callButton = (action) => guest.eval(`void document.querySelector('#calls [data-action="${action}"]').click()`);
  const silence = async (wanted) => {
    await guest.activate();
    await press(guest, "silence");
    await holds(wanted, guest, `document.getElementById("silence").title === "${wanted}"`);
  };
  const missed = (page, text) => holds(text, page,
    `[...document.querySelectorAll(".log:not([hidden]) .missed")].at(-1)?.textContent === "${text}"`);
  await press(guest, "home");
  await press(guest, "notify");
  await holds("the first notification", guest, `!!${noted("Notifications are on")}`);
  assert.equal(await guest.eval(`document.getElementById("notify").checked`), true);
  await shot(guest, "web-notify");
  await lobby(guest);
  await write(page, "are you there");
  await holds("a notification", guest, `${noted("Ann wrote to you")}?.isOpen`);
  assert.equal(await guest.eval(`JSON.stringify(window.notes).includes("are you there")`), false);
  await guest.eval(`void ${noted("Ann wrote to you")}.onclick()`);
  await label(guest, "title", "Ann");
  await says(guest, "are you there");
  await guest.activate();
  await holds("no notification", guest, `!${noted("Ann wrote to you")}.isOpen`);
  step("notifications tell of messages, but not what they say, and lead there");

  await lobby(guest);
  await pressCall(page);
  await holds("a call", guest, ringing);
  await holds("a notification of it", guest, `${noted("Ann is calling")}?.isOpen`);
  await label(guest, "title", "lobby");
  await shot(guest, "web-calling");
  await callButton("Decline");
  await holds("silence", guest, `document.getElementById("calls").hidden && !${noted("Ann is calling")}.isOpen`);
  await calls(page, "Call");
  await pressCall(page);
  await holds("another call", guest, ringing);
  await pressCall(page);
  await holds("silence", guest, `document.getElementById("calls").hidden`);
  await missed(page, "Nobody answered");
  await guest.eval(`void ${direct("Ann")}.click()`);
  await missed(guest, "Missed call");
  await shot(guest, "web-missed");
  assert.equal(await guest.eval(`document.querySelectorAll(".log:not([hidden]) .missed").length`), 1);
  step("a call rings anywhere, can be declined, and leaves a note if it is missed");

  await silence("Turn notifications on here");
  await lobby(guest);
  await page.activate();
  const before = await notes();
  await write(page, "no hurry");
  await holds("something new", guest, `${direct("Ann")}?.className === "unread"`);
  await pressCall(page);
  await holds("a quiet call", guest, ringing);
  await sleep(500);
  assert.equal(await notes(), before);
  await guest.activate();
  await callButton("Answer");
  await label(guest, "title", "Ann");
  await calls(guest, "Hang up");
  await hearsVoice(guest);
  await hearsVoice(page);
  await pressCall(guest);
  await pressCall(page);
  await calls(guest, "Call");
  await silence("Turn notifications off here");
  step("a silenced conversation notifies nobody, and its calls can still be answered");

  // `make` runs in the page and returns files, which are dropped there.
  const drop = async (page, make) => {
    await page.activate();
    await page.eval(`(async () => {
      const dataTransfer = new DataTransfer();
      for (const it of await (${make})()) dataTransfer.items.add(it);
      const drop = new DragEvent("drop", { dataTransfer, bubbles: true, cancelable: true });
      document.getElementById("chat").dispatchEvent(drop);
    })()`);
  };
  const attached = (page, count) => holds(`${count} files to send`, page,
    `document.querySelectorAll("#attached li").length === ${count} && !document.getElementById("send").disabled`);
  const onDisk = () => readdirSync(filesFolder).map((it) => readFileSync(join(filesFolder, it)));
  const figure = (name) => `[...document.querySelectorAll(".log:not([hidden]) figure")].find((it) => it.innerHTML.includes("${name}"))`;
  for (const each of [page, guest]) {
    await each.eval(`void (() => {
      window.confirm = () => true;
      window.saved = [];
      // The page may not fetch its own links, so remember what is behind them.
      const link = URL.createObjectURL.bind(URL), blobs = new Map();
      URL.createObjectURL = (blob) => {
        const url = link(blob);
        blobs.set(url, blob);
        return url;
      };
      // Instead of a download.
      HTMLAnchorElement.prototype.click = function () {
        blobs.get(this.href).text().then((text) => window.saved.push([this.download, text]));
      };
    })()`);
  }
  await drop(page, `async () => {
    const canvas = Object.assign(document.createElement("canvas"), { width: 1600, height: 1200 });
    const context = canvas.getContext("2d");
    for (const [index, color] of ["#264653", "#2a9d8f", "#e9c46a", "#e76f51"].entries()) {
      context.fillStyle = color;
      context.fillRect(index * 400, 0, 400, 1200);
    }
    // Grain, as small pictures need no preview.
    const grain = context.getImageData(0, 800, 1600, 400);
    for (let index = 0; index < grain.data.length; index++) if (index % 4 !== 3) grain.data[index] += Math.random() * 80 - 40;
    context.putImageData(grain, 0, 800);
    const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg"));
    if (blob.size <= 256 * 1024) throw new Error("too small for a preview");
    const place = "PLACE OF THE PHOTO";
    // A comment, right after the start.
    const comment = new Uint8Array([0xff, 0xfe, 0, place.length + 2, ...new TextEncoder().encode(place)]);
    const photo = new File([blob.slice(0, 2), comment, blob.slice(2)], "beach.jpg", { type: "image/jpeg" });
    return [photo, new File(["SECRET PLANS"], "plans.txt", { type: "text/plain" }), new File(["no"], "wrong.txt")];
  }`);
  await attached(page, 3);
  await page.eval(`void document.querySelector("#attached li:last-child button").click()`);
  await attached(page, 2);
  await shot(page, "web-attached");
  await write(page, "from the beach");
  await says(guest, "from the beach");
  assert.equal(await page.count("#attached li"), 0);
  await guest.activate();
  await holds("the preview", guest, `${figure("beach.jpg")}?.querySelector("img")?.naturalWidth === 960`);
  await shot(guest, "web-files");
  await guest.eval(`void ${figure("beach.jpg")}.querySelector("button.picture").click()`);
  await holds("the picture", guest, `document.getElementById("viewer").open && document.querySelector("#viewer img").naturalWidth === 1600`);
  await shot(guest, "web-viewer");
  await guest.eval(`void document.querySelector('#viewer [data-use="save"]').click()`);
  await holds("the saved picture", guest, `window.saved[0]?.[0] === "beach.jpg"`);
  assert.equal(await guest.eval(`window.saved[0][1].includes("PLACE OF THE PHOTO")`), false, "the photo tells no place");
  await guest.keys("Escape");
  await holds("no picture", guest, `!document.getElementById("viewer").open`);
  await guest.eval(`void ${figure("plans.txt")}.querySelector('[data-use="save"]').click()`);
  await holds("the saved text", guest, `window.saved[1]?.join() === "plans.txt,SECRET PLANS"`);
  assert.equal(onDisk().length, 3, "two files and a preview");
  assert.ok(!onDisk().some((it) => it.includes("SECRET PLANS")), "the server cannot read them");
  for (const text of ["SECRET PLANS", "plans.txt"]) assert.equal(contains(chatStore, text), false);
  step("a picture and a file go to a contact, and the server cannot read them");

  await drop(page, `async () => {
    const canvas = Object.assign(document.createElement("canvas"), { width: 640, height: 360 });
    const context = canvas.getContext("2d");
    const recorder = new MediaRecorder(canvas.captureStream(30), { mimeType: "video/webm" });
    const parts = [];
    recorder.ondataavailable = (it) => parts.push(it.data);
    recorder.start();
    for (let index = 0; index < 60; index++) {
      context.fillStyle = "#2a9d8f";
      context.fillRect(0, 0, 640, 360);
      context.fillStyle = "#e9c46a";
      context.fillRect(index * 8, 120, 120, 120);
      await new Promise((resolve) => setTimeout(resolve, 33));
    }
    await new Promise((resolve) => { recorder.onstop = resolve; recorder.stop(); });
    return [new File(parts, "ball.webm", { type: "video/webm" })];
  }`);
  await attached(page, 1);
  // Files need no text.
  await press(page, "send");
  await guest.activate();
  await holds("its preview", guest, `${figure("ball.webm")}?.querySelector("img")?.naturalWidth === 640`);
  await shot(guest, "web-video");
  await guest.eval(`void ${figure("ball.webm")}.querySelector(".picture").click()`);
  await holds("the video", guest, `${figure("ball.webm")}?.querySelector("video")?.currentTime > 0.2`);
  await shot(guest, "web-video-playing");
  step("a video plays inside a message");

  await page.activate();
  const options = `${figure("plans.txt")}.closest(".row").querySelector("button.more")`;
  await page.eval(`void ${options}.click()`);
  const remove = `[...document.querySelectorAll("#actions:not([hidden]) li")].find((it) => it.textContent === "Delete")`;
  await holds("Delete", page, `!!${remove}`);
  await shot(page, "web-options-files");
  await page.eval(`void ${remove}.click()`);
  await holds("the message to go", guest, `!${figure("plans.txt")}`);
  await until("its files to go", () => onDisk().length === 2);
  step("files go with their message");

  // On the phone in 3D.
  await guest.activate();
  await guest.navigate(`${web(PUBLIC_WEB)}tower.html?server=${encodeURIComponent(url(PRIVATE))}`);
  await until("the tower", () => guest.eval(`document.getElementById("problem").hidden`).catch(() => false), 60);
  await sleep(4000);
  const agentDoes = async (name, args = {}) => {
    const { body } = await ask(tokens.access_token, "tools/call", { name, arguments: args });
    assert.equal(body.result.isError, false, JSON.stringify(body));
  };
  const around = async () => {
    const { body } = await ask(tokens.access_token, "resources/read", { uri: "beamspeak://surroundings" });
    return JSON.parse(body.result.contents[0].text);
  };
  await agentDoes("enter_tower");
  await agentDoes("walk_to", { to: "@Bob", follow: true });
  await until("the agent beside Bob", async () =>
    (await around()).in_earshot.some((it) => it.who === "@Bob" && it.meters < 2));
  await agentDoes("say_nearby", { text: "hello Bob" });
  await sleep(1000);
  await shot(guest, "tower-agent");
  await guest.keys("Enter");
  await sleep(300);
  await guest.keys("hello scout", "Enter");
  await until("the agent hears Bob", async () =>
    (await around()).heard.some((it) => it.from === "@Bob" && it.text === "hello scout"));
  await agentDoes("leave_tower");
  step("an agent walks up to someone in 3D, and they talk");

  await write(page, "where are you");
  await guest.activate();
  await sleep(1500);
  await shot(guest, "tower-news");
  await guest.click("#tower");
  await guest.keys("p");
  await sleep(1500);
  await shot(guest, "tower-list");
  await guest.drag([900, 210], [900, 210]);
  await sleep(2500);
  await shot(guest, "tower-chat");
  await guest.keys("Enter");
  await sleep(300);
  await guest.keys("in the tower", "Enter");
  await says(page, "in the tower");
  await pressCall(page);
  await guest.activate();
  await sleep(1500);
  await shot(guest, "tower-ringing");
  await guest.drag([788, 194], [788, 194]);
  await hearsVoice(page);
  await hearsVoice(guest);
  await shot(guest, "tower-call");
  await guest.keys("p");
  await sleep(1500);
  await hearsVoice(page);
  await shot(guest, "tower-call-away");
  await pressCall(page);
  step("the phone in 3D shows private messages, and calls");
  await guest.navigate(web(PUBLIC_WEB));
  await status(guest, "Connected");

  const seen = (page, text) => page.eval(
    `[...document.querySelectorAll(".log:not([hidden]) .body")].some((it) => it.textContent === ${JSON.stringify(text)})`);
  // From the menu of a message or a person.
  const pick = async (page, button, action) => {
    await page.eval(`void ${button}.click()`);
    await holds(action, page, `[...document.querySelectorAll("#actions:not([hidden]) li")].some((it) => it.textContent === "${action}")`);
    await shot(page, `web-options-${action.toLowerCase()}`);
    await page.eval(`void [...document.querySelectorAll("#actions li")].find((it) => it.textContent === "${action}").click()`);
  };
  const wrote = (text) =>
    `[...document.querySelectorAll(".log:not([hidden]) .row")].find((it) => it.querySelector(".body")?.textContent === ${JSON.stringify(text)}).querySelector("button.more")`;
  for (const each of [page, guest]) {
    await each.activate();
    await each.eval(`void (window.confirm = () => true, window.prompt = () => "that hurts")`);
  }
  for (const [each, name] of [[guest, "Ann"], [page, "Bob"]]) {
    await holds(`conversation with ${name}`, each, `!!${direct(name)}`);
    await each.eval(`void ${direct(name)}.click()`);
    await label(each, "title", name);
  }
  // Only then are they connected to it.
  for (const each of [guest, page]) await says(each, "in the tower");
  await write(guest, "oh no");
  await says(page, "oh no");
  await says(guest, "oh no");
  await pick(guest, wrote("oh no"), "Delete");
  for (const each of [guest, page]) {
    await until("the message to go", async () => !(await seen(each, "oh no")));
  }
  assert.equal(await seen(page, "got it"), true);
  step("a deleted message is gone for everyone");

  await lobby(page);
  await lobby(guest);
  await label(guest, "title", "lobby");
  await label(page, "title", "lobby");
  await write(guest, "rude");
  await says(page, "rude");
  await pick(page, wrote("rude"), "Report");
  // The only owner is the one who reports.
  await trouble(page, "beamspeak.io/support");
  await pick(page, wrote("rude"), "Block");
  await until("the message to go", async () => !(await seen(page, "rude")));
  await trouble(page, "Blocked");
  await shot(page, "web-blocked");
  await write(guest, "still here");
  await write(page, "calm");
  await says(guest, "calm");
  await says(page, "calm");
  assert.equal(await seen(page, "still here"), false);
  await page.reload();
  await holds("the block after coming back", page, `!!${listed("Bob")}?.querySelector('[data-action="unblock"]')`);
  await shot(page, "web-blocked-list");
  await page.eval(`void ${listed("Bob")}.querySelector('[data-action="unblock"]').click()`);
  await until("no block", () => page.eval(`!${listed("Bob")}`));
  await lobby(page);
  await write(guest, "friends again");
  await says(page, "friends again");
  step("a blocked person is hidden, also after coming back, until they are not");

  // The block ended that they are contacts.
  await page.eval(`void ${direct("Bob")}.click()`);
  await holds("a closed conversation", page, `document.getElementById("text").disabled`);
  await says(page, "in the tower");
  await shot(page, "web-read-only");
  await lobby(page);
  // He learns of it a little later.
  await holds("no contact", guest, `!${listed("Ann")}`, NEWS);
  await pick(guest, wrote("calm"), "Ask to be a contact");
  await accept(page, "Bob");
  await lobby(page);
  step("someone in the same channel asks to be a contact, from a message");

  // A reinstall can keep the device identity but lose all the message keys.
  await guest.eval(`void Object.keys(localStorage).filter(name => name.startsWith("beamspeak.keys."))
    .forEach(name => localStorage.removeItem(name))`);
  await guest.reload();
  for (const [each, name] of [[guest, "Ann"], [page, "Bob"]]) {
    await holds(`conversation with ${name}`, each, `!!${direct(name)}`);
    await each.eval(`void ${direct(name)}.click()`);
    await label(each, "title", name);
  }
  await says(page, "in the tower");
  await holds("missing history keys", guest, `document.body.innerText.includes("cannot open or verify")`);
  await write(page, "after reinstall");
  await says(guest, "after reinstall");
  assert.equal(await seen(guest, "in the tower"), false);
  await lobby(page);
  await lobby(guest);
  step("a device with a new archive can read new private messages");

  await page.activate();
  await page.eval(`void (window.confirm = () => true)`);
  await press(page, "home");
  await fill("wanted", "bo");
  await submit("search");
  await trouble(page, "Nobody by that name lets others find them here");
  await guest.activate();
  await press(guest, "home");
  await press(guest, "discoverable");
  await press(guest, "share-status");
  await holds("the change", guest, `document.getElementById("discoverable").checked && document.getElementById("share-status").checked`);
  await sleep(1000);
  await page.activate();
  await submit("search");
  await holds("Bob", page, `document.getElementById("found").textContent.includes("Bob")`);
  await holds("his status", page, `${listed("Bob")}?.textContent.includes("Online")`, NEWS);
  await shot(page, "web-found");
  step("people are found and shown as online only if they want to");

  await page.eval(`void ${direct("Bob")}.click()`);
  await guest.eval(`void ${direct("Ann")}.click()`);
  await calls(page, "Call");
  await pressCall(page);
  await calls(guest, "Join call");
  await pressCall(guest);
  await hearsVoice(guest);
  await page.activate();
  await press(page, "home");
  await pick(page, `${listed("Bob")}.querySelector("button.more")`, "Remove contact");
  await holds("the end of the call", guest, `document.getElementById("mute").hidden && document.getElementById("call").hidden`);
  await holds("a closed conversation", guest, `document.getElementById("text").disabled`, NEWS);
  await says(guest, "after reinstall");
  step("removing a contact ends the call, and leaves what was said");

  // A private channel, first for a member.
  const policy = async (page, menu, label) => {
    const choice = `[...document.querySelectorAll("#${menu} li")].find((it) => it.textContent === ${JSON.stringify(label)})`;
    await holds(label, page, `!document.getElementById("rules").hidden && !!${choice}`);
    await page.eval(`(() => {
      document.querySelector("#${menu} button").click();
      ${choice}.click();
    })()`);
  };
  const invited = async (link) => {
    await guest.activate();
    await press(guest, "leave");
    await guest.reload();
    await connect(guest, link);
    await shows(guest, "preview");
  };
  await fill("channel", "den");
  await submit("new-channel");
  await label(page, "title", "den");
  await choose("Kept for good");
  await until("keeping", async () => (await kept()) === "Kept for good");
  await write(page, "from before");
  await says(page, "from before");
  await press(page, "access");
  await label(page, "roster-title", "den");
  await policy(page, "entry", "Only people let in");
  await holds("the change", page, `document.querySelector("#entry button").textContent === "Only people let in"`);
  await press(page, "invite");
  const inside = await until("invite", () => page.eval(`document.getElementById("link").value`));
  assert.match(inside, /ch-/);
  await shot(page, "web-channel");
  await invited(inside);
  await shot(guest, "web-preview");
  assert.match(await guest.text("preview-title"), /#den/);
  assert.match(await guest.text("preview-text"), /written from now on/);
  await press(guest, "accept");
  await openChannel(guest, "den");
  await openChannel(page, "den");
  await write(page, "for those inside");
  await says(guest, "for those inside");
  assert.equal(await seen(guest, "from before"), false);
  await lobby(guest);
  step("a member enters a private channel with an invite, and reads from then on");

  await page.activate();
  await press(page, "members");
  await holds("someone to remove", page, `document.querySelector("#roster-lists [data-user]")?.dataset.name === "Bob"`);
  await page.eval(`void document.querySelector("#roster-lists [data-user]").click()`);
  await trouble(guest, "turned you away");
  await until("nobody to remove", async () => (await page.count("#roster-lists [data-user]")) === 0);
  step("the owner removes them again");

  await holds("the space", page, `document.getElementById("space-note").textContent.includes(" used")`);
  await shot(page, "web-rules");
  for (const [choice, hidden] of [["Nobody", true], ["Members", false]]) {
    await policy(page, "files", choice);
    await holds(choice, page, `document.querySelector("#files button").textContent === "${choice}"
      && document.getElementById("attach").hidden === ${hidden}`);
  }
  step("the owner decides who can send files");

  await press(page, "invite");
  await until("the invite", async () => (await page.count("#roster-lists [data-code]")) === 1);
  const unused = await page.eval(`document.getElementById("link").value`);
  await page.eval(`void document.querySelector("#roster-lists [data-code]").click()`);
  await until("no invites", async () => (await page.count("#roster-lists [data-code]")) === 0);
  await guest.activate();
  await press(guest, "leave");
  await guest.reload();
  await connect(guest, unused);
  await trouble(guest, "already used");
  step("a cancelled invite lets nobody in");

  await page.activate();
  await openChannel(page, "den");
  await press(page, "access");
  await label(page, "roster-title", "den");
  assert.equal(await page.count("#roster-lists [data-user]"), 0, "removed from there as well");
  await press(page, "invite");
  const only = await until("invite", () => page.eval(`document.getElementById("link").value`));
  await invited(only);
  assert.match(await guest.text("preview-text"), /this channel only/);
  await press(guest, "accept");
  await openChannel(guest, "den");
  await status(guest, "Connected");
  assert.deepEqual(await guest.eval(`[...document.querySelectorAll("#channels [data-channel]")].map((it) => it.dataset.channel)`), ["den"]);
  assert.equal(await guest.eval(`localStorage.getItem("beamspeak.room")`), null);
  assert.equal(await guest.eval(`document.getElementById("members").hidden`), true);
  await shot(guest, "web-guest");
  await page.activate();
  await holds("the guest", page, `document.querySelector("#roster-lists [data-user]")?.dataset.name === "Bob"`, NEWS);
  await page.eval(`void document.querySelector("#roster-lists [data-user]").click()`);
  await holds("the end", guest, `document.getElementById("chat").hidden`);
  await trouble(guest, "turned you away");
  step("a guest sees one channel and nothing else, until an owner ends that");

  const entry = `document.querySelector("#entry button").textContent`;
  await page.eval(`void (window.confirm = () => false)`);
  await policy(page, "entry", "Every member");
  // Long enough for the server to have answered.
  await sleep(1500);
  assert.equal(await page.eval(entry), "Only people let in");
  await page.eval(`void (window.confirm = () => true)`);
  await policy(page, "entry", "Every member");
  await holds("an open channel", page, `${entry} === "Every member"`);
  await policy(page, "entry", "Only people let in");
  await holds("a private channel", page, `${entry} === "Only people let in"`);
  step("a private channel opens only if the owner is sure");

  manage("block", "Bob");
  await guest.reload();
  await connect(guest, url(PUBLIC));
  await trouble(guest, "blocked");
  step("a blocked account gets no passes");

  // A pretend device with only her passkey, as nobody could choose one.
  await firefox.newKey();
  await browser.activate();
  await browser.navigate("about:blank");
  await browser.navigate(manage("recover", "Ann", "--url", accounts).match(/http\S+/)[0]);
  await shows(browser, "start");
  await press(browser, "go");
  await shows(browser, "account");
  await browser.navigate("about:blank");
  await browser.navigate(`${accounts}/#delete`);
  await signIn(browser);
  await shows(browser, "deletion");
  await shot(browser, "account-deletion");
  const confirm = (name) => browser.eval(`(() => {
    document.getElementById("confirmation").value = ${JSON.stringify(name)};
    document.getElementById("delete").requestSubmit();
  })()`);
  await confirm("Bob");
  await trouble(browser, "not the name of your account");
  await confirm("@ann");
  await shows(browser, "deleted");
  assert.doesNotMatch(manage("list"), /Ann/);
  step("a person deletes their account");
  console.log("PASS");
} catch (error) {
  console.error(error);
  process.exitCode = 1;
  if (process.env.SHOTS) {
    for (const [name, each] of Object.entries(pages)) {
      const picture = await each.screenshot().catch(() => null);
      if (picture) writeFileSync(join(process.env.SHOTS, `failed-${name}.png`), Buffer.from(picture, "base64"));
    }
  }
} finally {
  await firefox?.close();
  for (const child of children) child.kill();
  rmSync(folder, { recursive: true, force: true });
}
process.exit();
