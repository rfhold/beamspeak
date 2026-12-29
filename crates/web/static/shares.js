// What people in voice show each other: capturing it, and the connection to the
// relay that carries it.
import { FrameWorker } from "./frames.js";

const PLACES = 2;
const SLOTS = 4;
const GATHER_TIMEOUT = 4000;
const FULL = { maxBitrate: 2_500_000 };
const SMALL = { maxBitrate: 200_000 };
const SMALLER = 4;

/// Firefox rounds sizes down after scaling, and sends nothing if width or
/// height are odd then. This is about the lowest scale from `least` where
/// neither is.
export function scale_for(width, height, least) {
  const even = (length) => 2 * Math.floor(length / 2);
  const isEven = (length) => Math.floor(length) % 2 === 0;
  if (isEven(width / least) && isEven(height / least)) return least;
  for (let across = even(width / least); across > 0; across -= 2) {
    const near = even((height * across) / width);
    for (const down of [near + 2, near]) {
      const from = Math.max(least, width / (across + 1), height / (down + 1));
      const to = Math.min(width / across, height / down);
      if (down > 0 && from < to) return (from + to) / 2;
    }
  }
  return least;
}

export function can_share_screens() {
  return typeof navigator.mediaDevices?.getDisplayMedia === "function";
}

/// Has the user choose a screen, a window or a tab in the browser's own dialog.
/// Must be called in response to a click or key.
export async function capture_screen() {
  // Otherwise a whole screen's sound has everyone's voices in it, who would
  // then hear themselves.
  const restricts = navigator.mediaDevices.getSupportedConstraints().restrictOwnAudio;
  const stream = await navigator.mediaDevices.getDisplayMedia({
    video: { width: { max: 1920 }, height: { max: 1080 }, frameRate: { max: 30 } },
    audio: {
      echoCancellation: false,
      noiseSuppression: false,
      autoGainControl: false,
      ...(restricts && { restrictOwnAudio: true }),
    },
    systemAudio: restricts ? "include" : "exclude",
    selfBrowserSurface: "exclude",
    surfaceSwitching: "include",
  });
  // Text has to stay readable, even if that takes fewer pictures.
  for (const track of stream.getVideoTracks()) track.contentHint = "detail";
  return stream;
}

export async function capture_camera() {
  const stream = await navigator.mediaDevices.getUserMedia({
    video: { width: { ideal: 1280 }, height: { ideal: 720 }, frameRate: { max: 30 } },
  });
  for (const track of stream.getVideoTracks()) track.contentHint = "motion";
  return stream;
}

export function is_screen(stream) {
  return stream.getVideoTracks()[0]?.getSettings().displaySurface === "monitor";
}

export function on_ended(stream, ended) {
  const [track] = stream.getVideoTracks();
  if (track) track.onended = () => ended();
}

export function stop_capture(stream) {
  for (const track of stream.getTracks()) {
    track.onended = null;
    track.stop();
  }
}

export class ShareLink {
  /// `report` gets "described" with the offer, "connected", "failed", or
  /// "changed" if other shares arrive.
  constructor(report) {
    this.report = report;
    this.pc = new RTCPeerConnection();
    this.streams = [];
    this.gauges = [];
    this.numbers = [];
    this.frames = new FrameWorker(({ data }) => {
      if (typeof data?.slot !== "number") return this.tell("failed");
      this.numbers[data.slot] = data.id;
      this.tell("changed");
    });
    try {
      this.places = Array.from({ length: PLACES }, (_, place) => this.addPlace(place));
      for (let slot = 0; slot < SLOTS; slot++) this.addSlot(slot);
    } catch (error) {
      this.close();
      throw error;
    }
    this.pc.onconnectionstatechange = () => {
      const state = this.pc.connectionState;
      if (state === "connected" || state === "failed") this.tell(state);
    };
    this.offer().catch(() => this.tell("failed"));
  }

  tell(event, detail = "") {
    // Later, because whoever hears of it may close this.
    queueMicrotask(() => this.report?.(event, detail));
  }

  addPlace(place) {
    const send = (kind, encoding) => {
      const init = { direction: "sendonly", ...(encoding && { sendEncodings: [encoding] }) };
      const { sender } = this.pc.addTransceiver(kind, init);
      this.frames.attach(sender, true, false, { place });
      return sender;
    };
    return { full: send("video", FULL), small: send("video", SMALL), sound: send("audio") };
  }

  addSlot(slot) {
    const receive = (kind) => {
      const { receiver } = this.pc.addTransceiver(kind, { direction: "recvonly" });
      this.frames.attach(receiver, false, true, { slot, isPicture: kind === "video" });
      return receiver.track;
    };
    this.streams[slot] = new MediaStream([receive("video"), receive("audio")]);
  }

  async offer() {
    await this.pc.setLocalDescription(await this.pc.createOffer());
    if (this.pc.iceGatheringState !== "complete") {
      await new Promise((done) => {
        const timer = setTimeout(done, GATHER_TIMEOUT);
        this.pc.onicegatheringstatechange = () => {
          if (this.pc.iceGatheringState !== "complete") return;
          clearTimeout(timer);
          done();
        };
      });
    }
    this.tell("described", this.pc.localDescription.sdp);
  }

  answer(sdp) {
    this.pc.setRemoteDescription({ type: "answer", sdp }).catch(() => this.tell("failed"));
  }

  /// Sends this, or nothing any more.
  send(place, stream) {
    const { full, small, sound } = this.places[place];
    const video = stream?.getVideoTracks()[0] ?? null;
    for (const sender of [full, small]) sender.replaceTrack(video).catch(() => {});
    sound.replaceTrack(stream?.getAudioTracks()[0] ?? null).catch(() => {});
    this.measure(place, video);
  }

  /// Follows the size of the picture, as windows change theirs.
  measure(place, video) {
    if (this.gauges[place]) this.gauges[place].onresize = this.gauges[place].srcObject = null;
    this.gauges[place] = undefined;
    if (!video) return;
    const gauge = (this.gauges[place] = document.createElement("video"));
    gauge.muted = true;
    gauge.onresize = () => {
      const { videoWidth: width, videoHeight: height } = gauge;
      if (!width || !height) return;
      const { full, small } = this.places[place];
      for (const [sender, least] of [[full, 1], [small, SMALLER]]) {
        const parameters = sender.getParameters();
        parameters.degradationPreference = video.contentHint === "detail" ? "maintain-resolution" : "balanced";
        for (const it of parameters.encodings) it.scaleResolutionDownBy = scale_for(width, height, least);
        sender.setParameters(parameters).catch(() => {});
      }
    };
    gauge.srcObject = new MediaStream([video]);
    gauge.play().catch(() => {});
  }

  /// `place` is below zero for what others share.
  install(place, id, key) {
    if (!key.length && place < 0) {
      this.numbers = this.numbers.map((it) => (it === id ? 0 : it));
      this.tell("changed");
    }
    this.frames.install(place >= 0, id, key, Math.max(place, 0));
  }

  /// The numbers of the shares that arrive, and their streams.
  arriving() {
    const pairs = this.numbers.map((number, slot) => [number, this.streams[slot]]);
    return pairs.filter(([number]) => number);
  }

  close() {
    this.report = undefined;
    this.places?.forEach((_, place) => this.measure(place, null));
    this.pc.onconnectionstatechange = this.pc.onicegatheringstatechange = null;
    this.pc.close();
    this.frames.close();
  }
}
