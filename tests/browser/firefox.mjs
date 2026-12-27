// Minimal WebDriver BiDi driver for headless Firefox.
import { spawn } from "node:child_process";
import { createConnection } from "node:net";
import { mkdtempSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";

export const sleep = (ms) => new Promise((resolve) => setTimeout(resolve, ms));

export async function until(what, check, seconds = 20) {
  const end = Date.now() + seconds * 1000;
  let last;
  while (Date.now() < end) {
    last = await check();
    if (last) return last;
    await sleep(100);
  }
  throw new Error(`timed out waiting for ${what}`);
}

// With `passkeys`, the browser also gets a pretend device that keeps some and
// always agrees to use them.
export async function launch(port, prefs, { passkeys = false } = {}) {
  // Set by scripts/virtual-audio.sh once routing is confirmed.
  if (!process.env.PULSE_SINK) throw new Error("refusing to use the real speakers");
  const profile = mkdtempSync(join(tmpdir(), "beamspeak-firefox-"));
  if (passkeys) {
    prefs = {
      ...prefs,
      "marionette.port": port + 1,
      "security.webauth.webauthn_enable_softtoken": true,
      "security.webauth.webauthn_enable_usbtoken": false,
    };
  }
  const lines = Object.entries(prefs).map(
    ([key, value]) => `user_pref(${JSON.stringify(key)}, ${JSON.stringify(value)});`,
  );
  writeFileSync(join(profile, "user.js"), lines.join("\n"));
  const child = spawn(
    "firefox",
    ["--headless", "--no-remote", "--profile", profile, `--remote-debugging-port=${port}`,
      ...(passkeys ? ["--marionette"] : [])],
    { stdio: "ignore" },
  );
  const exited = new Promise((resolve) => child.once("exit", resolve));

  // Only this older protocol has pretend devices. The session is the same.
  const marionette = passkeys ? await connectMarionette(port + 1) : null;
  const url = marionette
    ? (await marionette("WebDriver:NewSession", { webSocketUrl: true })).capabilities.webSocketUrl
    : `ws://127.0.0.1:${port}/session`;
  let key;
  // Exchanges the pretend device for one without passkeys.
  const newKey = async () => {
    if (key) await marionette("WebAuthn:RemoveVirtualAuthenticator", { authenticatorId: key });
    const added = await marionette("WebAuthn:AddVirtualAuthenticator", {
      protocol: "ctap2", transport: "internal", hasResidentKey: true,
      hasUserVerification: true, isUserConsenting: true, isUserVerified: true,
    });
    key = added.value ?? added;
  };
  if (passkeys) await newKey();
  const socket = await until("Firefox", () => open(url), 30);
  const pending = new Map();
  let next = 0;
  socket.onmessage = ({ data }) => {
    const message = JSON.parse(data);
    const request = pending.get(message.id);
    if (!request) return;
    pending.delete(message.id);
    clearTimeout(request.timeout);
    if (message.type === "error") request.reject(new Error(`${message.error}: ${message.message}`));
    else request.resolve(message.result);
  };
  socket.onclose = () => {
    for (const request of pending.values()) {
      clearTimeout(request.timeout);
      request.reject(new Error("Firefox disconnected"));
    }
    pending.clear();
  };
  const send = (method, params = {}) =>
    new Promise((resolve, reject) => {
      const id = ++next;
      const timeout = setTimeout(() => {
        pending.delete(id);
        reject(new Error(`Firefox stopped responding to ${method}`));
      }, 60000);
      pending.set(id, { resolve, reject, timeout });
      socket.send(JSON.stringify({ id, method, params }));
    });
  if (!marionette) await send("session.new", { capabilities: {} });

  return {
    newKey,
    async page(url) {
      const { context } = await send("browsingContext.create", { type: "window" });
      await send("browsingContext.setViewport", { context, viewport: { width: 1080, height: 720 } });
      await send("browsingContext.navigate", { context, url, wait: "complete" });
      return new Page(send, context);
    },
    async close() {
      socket.close();
      child.kill();
      await exited;
      rmSync(profile, { recursive: true, force: true });
    },
  };
}

async function connectMarionette(port) {
  const connect = () =>
    new Promise((resolve) => {
      const socket = createConnection(port, "127.0.0.1", () => resolve(socket));
      socket.on("error", () => resolve(null));
    });
  const socket = await until("Firefox", connect, 30);
  const pending = new Map();
  let next = 0;
  let received = Buffer.alloc(0);
  // Every message comes after its length and a colon.
  socket.on("data", (chunk) => {
    received = Buffer.concat([received, chunk]);
    for (;;) {
      const colon = received.indexOf(":");
      const end = colon + 1 + Number(received.subarray(0, colon));
      if (colon < 0 || received.length < end) return;
      const message = JSON.parse(received.subarray(colon + 1, end));
      received = received.subarray(end);
      if (!Array.isArray(message)) continue;
      const [, id, error, result] = message;
      const { resolve, reject } = pending.get(id);
      if (error) reject(new Error(error.message));
      else resolve(result);
    }
  });
  return (name, params) =>
    new Promise((resolve, reject) => {
      const id = ++next;
      pending.set(id, { resolve, reject });
      const text = JSON.stringify([0, id, name, params]);
      socket.write(`${Buffer.byteLength(text)}:${text}`);
    });
}

function open(url) {
  return new Promise((resolve) => {
    const socket = new WebSocket(url);
    socket.onopen = () => resolve(socket);
    socket.onerror = () => resolve(null);
  });
}

// As WebDriver names them.
const KEYS = { Tab: "\uE004", Enter: "\uE007", F2: "\uE032", F3: "\uE033", Escape: "\uE00C", ArrowUp: "\uE013", ArrowDown: "\uE015" };

class Page {
  constructor(send, context) {
    this.send = send;
    this.context = context;
  }

  async eval(expression) {
    const { result, exceptionDetails } = await this.send("script.evaluate", {
      expression: `(async () => JSON.stringify(await (${expression})))()`,
      target: { context: this.context },
      awaitPromise: true,
      userActivation: true,
    });
    if (exceptionDetails) throw new Error(exceptionDetails.text);
    return result.type === "string" ? JSON.parse(result.value) : undefined;
  }

  count(selector) {
    return this.eval(`document.querySelectorAll(${JSON.stringify(selector)}).length`);
  }

  text(id) {
    return this.eval(`document.getElementById(${JSON.stringify(id)}).textContent`);
  }

  // Types text and presses keys, given by name, on whatever has focus.
  keys(...keys) {
    const actions = keys.flatMap((key) => {
      const value = KEYS[key];
      return [...(value ? [value] : key)].flatMap((value) => [
        { type: "keyDown", value },
        { type: "keyUp", value },
      ]);
    });
    return this.perform({ type: "key", id: "keyboard", actions });
  }

  // Holds a key until released.
  hold(value) {
    return this.perform({ type: "key", id: "keyboard", actions: [{ type: "keyDown", value }] });
  }

  release(value) {
    return this.perform({ type: "key", id: "keyboard", actions: [{ type: "keyUp", value }] });
  }

  // Slowly enough for something that looks at the mouse once per frame.
  drag([fromX, fromY], [toX, toY]) {
    const wait = { type: "pause", duration: 700 };
    return this.perform({
      type: "pointer",
      id: "mouse",
      actions: [
        { type: "pointerMove", x: fromX, y: fromY }, wait,
        { type: "pointerDown", button: 0 }, wait,
        { type: "pointerMove", x: toX, y: toY }, wait,
        { type: "pointerUp", button: 0 }, wait,
      ],
    });
  }

  selectAll() {
    return this.perform({
      type: "key",
      id: "keyboard",
      actions: [
        { type: "keyDown", value: "\uE009" },
        { type: "keyDown", value: "a" },
        { type: "keyUp", value: "a" },
        { type: "keyUp", value: "\uE009" },
      ],
    });
  }

  // Clicks the middle of the first element that matches, wherever that is.
  async click(selector) {
    const [x, y] = await this.eval(`(() => {
      const box = document.querySelector(${JSON.stringify(selector)}).getBoundingClientRect();
      return [box.x + box.width / 2, box.y + box.height / 2].map(Math.round);
    })()`);
    await this.perform({
      type: "pointer",
      id: "mouse",
      actions: [
        { type: "pointerMove", x, y },
        { type: "pointerDown", button: 0 },
        { type: "pointerUp", button: 0 },
      ],
    });
  }

  // Whether assistive technology finds something with this role and name.
  async offers(role, name) {
    const { nodes } = await this.send("browsingContext.locateNodes", {
      context: this.context,
      maxNodeCount: 1,
      locator: { type: "accessibility", value: { role, name } },
    });
    return nodes.length > 0;
  }

  resize(width, height) {
    return this.send("browsingContext.setViewport", {
      context: this.context,
      viewport: { width, height },
    });
  }

  perform(source) {
    return this.send("input.performActions", { context: this.context, actions: [source] });
  }

  // Puts a finger down at one place, moves it to another, and holds it there.
  touch([fromX, fromY], [toX, toY], ms) {
    return this.perform({
      type: "pointer",
      id: "finger",
      parameters: { pointerType: "touch" },
      actions: [
        { type: "pointerMove", x: fromX, y: fromY },
        { type: "pointerDown", button: 0 },
        { type: "pointerMove", x: toX, y: toY, duration: 100 },
        { type: "pause", duration: ms },
        { type: "pointerUp", button: 0 },
      ],
    });
  }

  async screenshot() {
    const { data } = await this.send("browsingContext.captureScreenshot", { context: this.context });
    return data;
  }

  // Brings the page to the front, which some features need.
  activate() {
    return this.send("browsingContext.activate", { context: this.context });
  }

  navigate(url) {
    return this.send("browsingContext.navigate", { context: this.context, url, wait: "complete" });
  }

  reload() {
    return this.send("browsingContext.reload", { context: this.context, wait: "complete" });
  }

  close() {
    return this.send("browsingContext.close", { context: this.context });
  }

  // Dominant frequency and level of every stream the page is playing.
  heard() {
    return this.eval(`(async () => {
      const context = new AudioContext();
      await context.resume();
      const taps = [...document.querySelectorAll("#playback audio")]
        .filter((audio) => audio.srcObject && !audio.paused)
        .map((audio) => {
          const analyser = context.createAnalyser();
          analyser.fftSize = 8192;
          context.createMediaStreamSource(audio.srcObject).connect(analyser);
          return analyser;
        });
      await new Promise((resolve) => setTimeout(resolve, 600));
      const heard = taps.map((analyser) => {
        const bins = new Float32Array(analyser.frequencyBinCount);
        analyser.getFloatFrequencyData(bins);
        const peak = bins.indexOf(Math.max(...bins));
        return { hz: (peak * context.sampleRate) / analyser.fftSize, db: bins[peak] };
      });
      await context.close();
      return heard;
    })()`);
  }
}
