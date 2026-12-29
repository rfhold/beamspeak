// Real browsers against the part of the relay that passes on what people
// share. One page holds two people who share a colored picture each, and one
// who watches. Run through scripts/test-relay.sh. With CHROME, that program is
// used instead of Firefox.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { readFileSync } from "node:fs";
import { networkInterfaces } from "node:os";
import { createServer } from "node:http";
import * as chrome from "./chrome.mjs";
import * as firefox from "./firefox.mjs";
import { sleep, until } from "./firefox.mjs";

// Browsers do not use loopback for WebRTC.
const address = Object.values(networkInterfaces()).flat()
  .find((it) => it.family === "IPv4" && !it.internal)?.address;
assert.ok(address, "this test needs a network");
const relay = spawn("target/debug/examples/console", [address], { stdio: ["pipe", "pipe", "inherit"] });
let output = "";
relay.stdout.on("data", (chunk) => (output += chunk));
const tell = (line) => relay.stdin.write(line + "\n");
const ask = async (line) => {
  output = "";
  tell(line);
  return (await until("answer", () => output.endsWith("\n") && output)).trim();
};

// The page uses the encryption of the web client.
const web = createServer(({ url }, response) => {
  const file = url.slice(1);
  if (!/^(transform\.js|beamspeak_media(_bg)?\.(js|wasm))$/.test(file)) {
    response.setHeader("content-type", "text/html");
    return response.end("<!doctype html><title>sharing test</title>");
  }
  response.setHeader("content-type", file.endsWith("js") ? "text/javascript" : "application/wasm");
  response.end(readFileSync(`target/web/${file}`));
}).listen(18798, "127.0.0.1");

const PAGE = `
  window.people = {};
  const worker = () => new Worker("/transform.js", { type: "module" });
  const secret = (video) => new Uint8Array(32).fill(video);

  // Moves all the time, but its upper left corner has always the same color.
  window.film = (color) => {
    const canvas = Object.assign(document.createElement("canvas"), { width: 1920, height: 1080 });
    const context = canvas.getContext("2d", { alpha: false });
    let count = 0;
    setInterval(() => {
      count++;
      context.fillStyle = "#222";
      context.fillRect(0, 0, 1920, 1080);
      context.fillStyle = "#ddd";
      context.font = "24px monospace";
      for (let y = 0; y < 1080; y += 60) context.fillText("line " + (y + count) + " some text that moves ".repeat(4), 500, y);
      context.fillStyle = color;
      context.fillRect(0, 0, 480, 540);
    }, 33);
    return canvas.captureStream(30).getVideoTracks()[0];
  };

  window.connect = async (id, video, color) => {
    const pc = new RTCPeerConnection();
    const sending = worker(), receiving = worker();
    const attach = (end, from, options) => (end.transform = new RTCRtpScriptTransform(from, options));
    const failed = [];
    for (const it of [sending, receiving]) it.onmessage = it.onerror = (event) => failed.push(String(event.data ?? event.message));
    const track = video && film(color);
    for (let place = 0; place < 2; place++) {
      for (const [scale, maxBitrate] of [[1, 2.5e6], [4, 2e5]]) {
        const tr = pc.addTransceiver("video", {
          direction: "sendonly", sendEncodings: [{ maxBitrate, scaleResolutionDownBy: scale }],
        });
        attach(tr.sender, sending, { sender: true, relayed: true });
        if (video && place === 0) await tr.sender.replaceTrack(track);
      }
      attach(pc.addTransceiver("audio", { direction: "sendonly" }).sender, sending, { sender: true, relayed: true });
    }
    const slots = [0, 1, 2, 3].map(() => {
      const { receiver } = pc.addTransceiver("video", { direction: "recvonly" });
      attach(receiver, receiving, { sender: false, relayed: true });
      const sound = pc.addTransceiver("audio", { direction: "recvonly" }).receiver;
      attach(sound, receiving, { sender: false, relayed: true });
      const element = Object.assign(document.createElement("video"), { muted: true, autoplay: true, playsInline: true });
      element.srcObject = new MediaStream([receiver.track]);
      document.body.append(element);
      element.play().catch(() => {});
      return { receiver, element };
    });
    if (video) sending.postMessage({ sender: true, id: video, key: secret(video) });
    people[id] = { pc, slots, failed, receiving };
    await pc.setLocalDescription();
    return pc.localDescription.sdp;
  };

  // What someone sees: the size, the color and how many pictures there were.
  window.look = async (id) => {
    const seen = [];
    for (const { receiver, element } of people[id].slots) {
      const canvas = Object.assign(document.createElement("canvas"), { width: 8, height: 8 });
      const context = canvas.getContext("2d");
      if (element.videoWidth) context.drawImage(element, 0, 0, element.videoWidth, element.videoHeight, 0, 0, 8, 8);
      const [r, g, b] = context.getImageData(0, 0, 1, 1).data;
      let stats = {};
      (await receiver.getStats()).forEach((it) => { if (it.type === "inbound-rtp") stats = it; });
      const color = r > 150 && b < 100 ? "red" : b > 150 && r < 100 ? "blue" : "other";
      seen.push({
        width: element.videoWidth, color, decoded: stats.framesDecoded ?? 0, keys: stats.keyFramesDecoded,
        received: stats.framesReceived, dropped: stats.framesDropped, lost: stats.packetsLost, pli: stats.pliCount,
        sources: receiver.getContributingSources().map((it) => it.source),
      });
    }
    return { seen, failed: people[id].failed, state: people[id].pc.connectionState };
  };
`;

const step = (name) => console.log(`ok - ${name}`);
const [RED, BLUE] = [101, 102];
let browser;
try {
  browser = process.env.CHROME
    ? await chrome.launch(process.env.CHROME, ["--disable-features=WebRtcHideLocalIpsWithMdns"])
    : await firefox.launch(18791, {
      "media.autoplay.default": 0,
      "media.peerconnection.ice.obfuscate_host_addresses": false,
      "browser.shell.checkDefaultBrowser": false,
      "datareporting.policy.dataSubmissionEnabled": false,
    });
  const page = await browser.page("http://127.0.0.1:18798/");
  await page.eval(`(() => {${PAGE}})()`);
  tell(`share 1 0 ${RED}`);
  tell(`share 2 0 ${BLUE}`);
  for (const [id, video, color] of [[1, RED, "#f00"], [2, BLUE, "#00f"], [3, 0, ""]]) {
    const offer = await page.eval(`connect(${id}, ${video}, "${color}")`);
    const answer = await ask(`join-video ${id} ${offer.replaceAll("\r\n", "\\n")}`);
    const sdp = JSON.stringify(answer.replaceAll("\\n", "\r\n"));
    await page.eval(`people[${id}].pc.setRemoteDescription({ type: "answer", sdp: ${sdp} })`);
  }
  await until("connections", () =>
    page.eval(`Object.values(people).every(({ pc }) => pc.connectionState === "connected")`));
  step("connects");
  await page.eval(`[${RED}, ${BLUE}].forEach((video) =>
    people[3].receiving.postMessage({ sender: false, id: video, key: new Uint8Array(32).fill(video) }))`);

  let last;
  const look = async () => (last = await page.eval("look(3)"));
  // It has to go on, too, and not only begin.
  const sees = async (what, wanted, seconds = 15) => {
    const start = Date.now();
    const shown = (it) => it.seen.filter(({ width }) => width)
      .find(({ width, color }) => color === wanted[0] && (wanted[1] === "full" ? width > 900 : width > 0 && width <= 480));
    await until(what, async () => shown(await look()), seconds)
      .catch((error) => { throw new Error(`${error.message}: ${JSON.stringify(last)}`); });
    const took = Date.now() - start;
    const before = shown(last).decoded;
    await sleep(2000);
    const after = shown(await look())?.decoded;
    assert.ok(after - before > 20, `${what} goes on: ${before} to ${after}, ${JSON.stringify(last)}`);
    step(`${what} (${took} ms, ${Math.round((after - before) / 2)} pictures a second)`);
  };
  tell(`watch 3 ${RED} small`);
  await sees("red comes in small", ["red", "small"]);
  tell(`watch 3 ${RED} full`);
  await sees("red becomes full", ["red", "full"]);
  tell(`watch 3 ${RED} none`);
  tell(`watch 3 ${BLUE} full`);
  await sees("blue follows", ["blue", "full"]);
  tell(`watch 3 ${BLUE} small`);
  await sees("blue becomes small", ["blue", "small"]);
  for (let i = 0; i < 6; i++) {
    tell(`watch 3 ${BLUE} ${i % 2 ? "small" : "full"}`);
    await sleep(700);
  }
  tell(`watch 3 ${BLUE} none`);
  tell(`watch 3 ${RED} full`);
  await sees("red comes back after many changes", ["red", "full"]);
  tell(`watch 3 ${BLUE} full`);
  await sees("both show at once", ["blue", "full"]);
  await sees("and red goes on beside it", ["red", "full"]);
  assert.deepEqual(last.failed, []);
  console.log(JSON.stringify(last.seen.slice(0, 2)));
  console.log("PASS");
} catch (error) {
  console.error(error);
  process.exitCode = 1;
} finally {
  await browser?.close();
  relay.kill();
  web.close();
}
process.exit();
