import init, { Frames } from "./beamspeak_media.js";

// All tracks on this link share one replay window per speaker.
let frames;
function fail() {
  frames = undefined;
  self.postMessage("failed");
  self.close();
}

const ready = init().then(() => {
  frames = new Frames();
});
ready.catch(fail);
self.onmessageerror = fail;
self.onmessage = ({ data: { sender, id, key } }) => {
  ready.then(() => {
    try {
      if (sender) frames.set_sender(id, key);
      else frames.set_receiver(id, key);
    } finally {
      key.fill(0);
    }
  }).catch(fail);
};

self.onrtctransform = ({ transformer }) => {
  const { readable, writable, options: { sender, relayed } } = transformer;
  const stream = new TransformStream({
    transform(frame, controller) {
      if (!frames) return;
      const data = new Uint8Array(frame.data);
      const expected = relayed ? frame.getMetadata().contributingSources?.[0] ?? 0 : 0;
      const output = sender ? frames.encrypt(data) : frames.decrypt(expected, data);
      if (!output) return;
      frame.data = output.buffer;
      controller.enqueue(frame);
    },
  });
  readable.pipeThrough(stream).pipeTo(writable).catch(fail);
};
