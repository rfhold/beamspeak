// Just enough of a driver for headless Chromium to run scripts in a page.
import { spawn } from "node:child_process";
import { mkdtempSync, rmSync } from "node:fs";
import { tmpdir } from "node:os";
import { join } from "node:path";
import { sleep, until } from "./firefox.mjs";

export async function launch(program, flags = []) {
  if (!process.env.PULSE_SINK) throw new Error("refusing to use the real speakers");
  const profile = mkdtempSync(join(tmpdir(), "beamspeak-chrome-"));
  const child = spawn(program, [
    "--headless=new", "--no-first-run", `--user-data-dir=${profile}`, "--remote-debugging-port=0",
    "--autoplay-policy=no-user-gesture-required", ...flags, "about:blank",
  ], { stdio: ["ignore", "ignore", "pipe"] });
  const exited = new Promise((resolve) => child.once("exit", resolve));
  let log = "";
  child.stderr.on("data", (chunk) => (log += chunk));
  const port = await until("Chromium", () => log.match(/127\.0\.0\.1:(\d+)\/devtools/)?.[1]);

  const page = async (address) => {
    const made = await fetch(`http://127.0.0.1:${port}/json/new?${encodeURIComponent(address)}`, { method: "PUT" });
    const socket = new WebSocket((await made.json()).webSocketDebuggerUrl);
    await new Promise((resolve, reject) => { socket.onopen = resolve; socket.onerror = reject; });
    const waiting = new Map();
    let last = 0;
    socket.onmessage = ({ data }) => {
      const answer = JSON.parse(data);
      waiting.get(answer.id)?.(answer);
      waiting.delete(answer.id);
    };
    const send = async (method, params) => {
      const id = ++last;
      const answer = new Promise((resolve) => waiting.set(id, resolve));
      socket.send(JSON.stringify({ id, method, params }));
      const { result, error } = await answer;
      const problem = error ?? result.exceptionDetails;
      if (problem) throw new Error(problem.exception?.description ?? JSON.stringify(problem));
      return result;
    };
    const it = {
      async eval(expression) {
        const params = { expression, awaitPromise: true, returnByValue: true, userGesture: true };
        return (await send("Runtime.evaluate", params)).result.value;
      },
      async key(type, key) {
        const code = key.length === 1 ? `Key${key.toUpperCase()}` : key;
        const windowsVirtualKeyCode = { Escape: 27, Enter: 13 }[key] ?? key.toUpperCase().charCodeAt(0);
        const text = type === "keyDown" && key.length === 1 ? key : undefined;
        await send("Input.dispatchKeyEvent", { type, key, code, windowsVirtualKeyCode, text });
      },
      hold: (key) => it.key("keyDown", key),
      release: (key) => it.key("keyUp", key),
      async keys(...keys) {
        for (const key of keys) {
          await it.hold(key);
          await it.release(key);
        }
      },
      // Slowly enough for something that looks at the mouse once per frame.
      async drag(from, to) {
        for (const [type, [x, y]] of [["mouseMoved", from], ["mousePressed", from], ["mouseMoved", to], ["mouseReleased", to]]) {
          const button = type === "mouseMoved" ? "none" : "left";
          await send("Input.dispatchMouseEvent", { type, x, y, button, clickCount: 1 });
          await sleep(700);
        }
      },
      async screenshot() {
        return (await send("Page.captureScreenshot", { format: "png" })).data;
      },
    };
    await until("the page", () => it.eval(`document.readyState === "complete" && location.href !== "about:blank"`));
    return it;
  };
  const close = async () => {
    child.kill();
    await exited;
    rmSync(profile, { recursive: true, force: true, maxRetries: 10, retryDelay: 200 });
  };
  return { page, close };
}
