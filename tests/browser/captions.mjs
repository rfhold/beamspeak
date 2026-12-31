import assert from "node:assert/strict";
import { readFile } from "node:fs/promises";

const source = await readFile(new URL("../../crates/web/static/captions.js", import.meta.url), "utf8");
const moduleURL = `data:text/javascript;base64,${Buffer.from(source).toString("base64")}`;
let hide, active, status = "downloadable";
const results = [];
const report = (...args) => results.push(args);
class Recognition {
  static available(options) {
    assert.deepEqual(options, { langs: [navigator.language], processLocally: true });
    return status;
  }
  get processLocally() { return this.local; }
  set processLocally(value) { this.local = value; }
  start() {
    assert.equal(this.processLocally, true);
    active = this;
  }
  abort() { this.stopped = true; }
}
globalThis.window = {
  SpeechRecognition: Recognition,
  addEventListener(type, handler) {
    assert.equal(type, "pagehide");
    hide = handler;
  },
};
const captions = await import(moduleURL);
assert.equal(captions.supported(), true);
await captions.transcribe(1, report);
assert.equal(active, undefined);
assert.deepEqual(results.pop(), ["", true]);
status = "available";
await captions.transcribe(2, report);
const first = active;
const event = { results: [{ 0: { transcript: "hello" }, isFinal: true }], resultIndex: 0 };
first.onresult(event);
assert.deepEqual(results.pop(), ["hello", true]);
await captions.transcribe(3, report);
assert.equal(first.stopped, true);
first.onresult(event);
hide();
assert.equal(active.stopped, true);
active.onresult(event);
const pending = captions.transcribe(4, report);
captions.abort();
await pending;
assert.equal(active.stopped, true);
assert.deepEqual(results, []);
delete globalThis.window;
