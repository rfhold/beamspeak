import init, { Frames } from "./beamspeak_media.js";

// In milliseconds, between requests for a whole picture.
const PATIENCE = 500;

// All tracks on this link share one replay window per speaker or share. What
// the user sends has a counter for each place, of which voice has only one.
let received;
let sent;
// What each slot has the pictures of, as far as the page knows.
const named = new Map();
function fail() {
  received = sent = undefined;
  self.postMessage("failed");
  self.close();
}

const ready = init().then(() => {
  received = new Frames();
  sent = [new Frames(), new Frames()];
});
ready.catch(fail);
self.onmessageerror = fail;
self.onmessage = ({ data: { sender, place = 0, id, key } }) => {
  ready.then(() => {
    try {
      if (sender) sent[place].set_sender(id, key);
      else {
        received.set_receiver(id, key);
        // The page forgets it too, and has to be told if it comes back.
        if (!key.length) named.forEach((it, slot) => it === id && named.delete(slot));
      }
    } finally {
      key.fill(0);
    }
  }).catch(fail);
};

function encrypt({ place = 0 }) {
  return (frame, controller) => {
    const output = sent?.[place].encrypt(new Uint8Array(frame.data));
    if (!output) return;
    frame.data = output.buffer;
    controller.enqueue(frame);
  };
}

function decrypt({ relayed, slot, isPicture }, transformer) {
  let incomplete = false;
  let asked = 0;
  return (frame, controller) => {
    if (!received) return;
    const id = relayed ? frame.getMetadata().contributingSources?.[0] ?? 0 : 0;
    const output = received.decrypt(id, new Uint8Array(frame.data));
    // Pictures build on those before.
    if (isPicture) {
      incomplete = !output || (incomplete && frame.type !== "key");
      const now = performance.now();
      if (incomplete && now - asked > PATIENCE) {
        asked = now;
        transformer.sendKeyFrameRequest?.()?.catch?.(() => {});
      }
    }
    if (!output || (isPicture && incomplete)) return;
    if (isPicture && named.get(slot) !== id) {
      named.set(slot, id);
      self.postMessage({ slot, id });
    }
    frame.data = output.buffer;
    controller.enqueue(frame);
  };
}

self.onrtctransform = ({ transformer }) => {
  const { readable, writable, options } = transformer;
  const transform = options.sender ? encrypt(options) : decrypt(options, transformer);
  readable.pipeThrough(new TransformStream({ transform })).pipeTo(writable).catch(fail);
};
