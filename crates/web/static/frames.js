export class FrameWorker {
  constructor(failed) {
    if (typeof RTCRtpScriptTransform !== "function" ||
        !("transform" in RTCRtpSender.prototype) ||
        !("transform" in RTCRtpReceiver.prototype)) {
      throw new Error("Voice requires WebRTC encoded transforms");
    }
    this.worker = new Worker(new URL("./transform.js", import.meta.url), { type: "module" });
    this.worker.onerror = this.worker.onmessage = this.worker.onmessageerror = failed;
  }

  attach(endpoint, sender, relayed, more = {}) {
    const transform = new RTCRtpScriptTransform(this.worker, { sender, relayed, ...more });
    endpoint.transform = transform;
    if (endpoint.transform !== transform) throw new Error("Voice transform unavailable");
  }

  install(sender, id, bytes, place = 0) {
    // The borrowed view points into the client's wasm memory.
    const key = bytes.slice();
    this.worker.postMessage({ sender, place, id, key }, [key.buffer]);
  }

  close() {
    this.worker.onerror = this.worker.onmessage = this.worker.onmessageerror = null;
    this.worker.terminate();
  }
}
