// Real browsers against the voice relay: one page holds four players' WebRTC
// connections, each sending its own tone. Run through scripts/test-relay.sh.
import assert from "node:assert/strict";
import { spawn } from "node:child_process";
import { networkInterfaces } from "node:os";
import { createServer } from "node:http";
import { launch, until } from "./firefox.mjs";

// Browsers do not use loopback for WebRTC.
const address = Object.values(networkInterfaces()).flat()
  .find((it) => it.family === "IPv4" && !it.internal)?.address;
assert.ok(address, "this test needs a network");
const relay = spawn("target/debug/examples/console", [address], { stdio: ["pipe", "pipe", "inherit"] });
let output = "";
relay.stdout.on("data", (chunk) => (output += chunk));
const ask = async (line) => {
  output = "";
  relay.stdin.write(line + "\n");
  return (await until("answer", () => output.endsWith("\n") && output)).trim();
};
const place = (id, x) => relay.stdin.write(`place ${id} ${x}\n`);

const web = createServer((_, response) => {
  response.setHeader("content-type", "text/html");
  response.end("<!doctype html><title>relay test</title>");
}).listen(18797, "127.0.0.1");

const TONES = { 1: 440, 2: 600, 3: 800, 4: 1000 };
const step = (name) => console.log(`ok - ${name}`);
let firefox;
try {
  firefox = await launch(18796, {
    "media.autoplay.default": 0,
    "media.peerconnection.ice.obfuscate_host_addresses": false,
    "browser.shell.checkDefaultBrowser": false,
    "datareporting.policy.dataSubmissionEnabled": false,
  });
  console.log(`# Firefox ${firefox.version}`);
  const page = await firefox.page("http://127.0.0.1:18797/");
  await page.eval(`(() => {
    window.context = new AudioContext();
    window.players = {};
    return context.resume();
  })()`);
  for (const [id, hz] of Object.entries(TONES)) {
    const offer = await page.eval(`(async () => {
      const pc = new RTCPeerConnection();
      const tone = new OscillatorNode(context, { frequency: ${hz} });
      const out = context.createMediaStreamDestination();
      tone.connect(out);
      tone.start();
      pc.addTransceiver(out.stream.getAudioTracks()[0], { direction: "sendonly" });
      const voices = [0, 1].map(() => {
        const { receiver } = pc.addTransceiver("audio", { direction: "recvonly" });
        const stream = new MediaStream([receiver.track]);
        const player = new Audio();
        player.srcObject = stream;
        player.muted = true;
        player.play();
        const analyser = new AnalyserNode(context, { fftSize: 8192, smoothingTimeConstant: 0 });
        context.createMediaStreamSource(stream).connect(analyser);
        return { receiver, analyser };
      });
      players[${id}] = { pc, voices };
      await pc.setLocalDescription();
      return pc.localDescription.sdp;
    })()`);
    const answer = await ask(`join ${id} ${offer.replaceAll("\r\n", "\\n")}`);
    const sdp = answer.replaceAll("\\n", "\r\n");
    await page.eval(`players[${id}].pc.setRemoteDescription({ type: "answer", sdp: ${JSON.stringify(sdp)} })`);
  }
  await until("connections", () =>
    page.eval(`Object.values(players).every(({ pc }) => pc.connectionState === "connected")`));
  step("connects");

  // Who each voice claims to be, and the tone that is really in it.
  const heardBy = (id) => page.eval(`players[${id}].voices.map(({ receiver, analyser }) => {
    const bins = new Float32Array(analyser.frequencyBinCount);
    analyser.getFloatFrequencyData(bins);
    const peak = bins.indexOf(Math.max(...bins));
    const [source] = receiver.getContributingSources().sort((a, b) => b.timestamp - a.timestamp);
    const current = source && performance.timeOrigin + performance.now() - source.timestamp < 500;
    return [current ? source.source : null, bins[peak] > -60 ? peak * context.sampleRate / 8192 : null];
  })`);
  const hears = async (id, speakers) => {
    let last;
    await until(`${id} to hear ${speakers}`, async () => {
      last = await heardBy(id);
      const active = last.filter(([who, hz]) => who !== null && hz !== null);
      return active.map(([who]) => who).sort().join() === speakers.join()
        && active.every(([who, hz]) => Math.abs(hz - TONES[who]) < 12);
    }, 10).catch((error) => { throw new Error(`${error.message}, but it hears ${JSON.stringify(last)}`); });
  };
  place(1, 0); place(2, 1); place(3, 2); place(4, 50);
  await hears(1, [2, 3]);
  await hears(2, [1, 3]);
  step("every voice comes with its speaker's id");

  place(1, 51);
  await hears(1, [4]);
  await hears(4, [1]);
  await hears(2, [3]);
  place(1, 0);
  await hears(1, [2, 3]);
  await hears(4, []);
  step("walking changes voices without reconnecting");
  console.log("PASS");
} catch (error) {
  console.error(error);
  process.exitCode = 1;
} finally {
  await firefox?.close();
  relay.kill();
  web.close();
}
process.exit();
