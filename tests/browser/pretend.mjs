// Runs in a page, in place of the browser's own dialog for choosing a screen.
// Starts with an odd size, which windows can have. Draws one color that changes a little, and plays a tone.
export const fakeScreen = `navigator.mediaDevices.getDisplayMedia = async () => {
  const canvas = Object.assign(document.createElement("canvas"), { width: 1601, height: 901 });
  const draw = canvas.getContext("2d");
  let count = 0;
  const timer = setInterval(() => {
    draw.fillStyle = "rgb(200, 30, 40)";
    draw.fillRect(0, 0, canvas.width, canvas.height);
    draw.fillStyle = "white";
    draw.font = "80px sans-serif";
    draw.fillText("Shared screen " + ++count, 80, 160);
  }, 50);
  const stream = canvas.captureStream(20);
  const context = new AudioContext();
  const tone = context.createOscillator(), sound = context.createMediaStreamDestination();
  tone.connect(sound);
  tone.start();
  stream.addTrack(sound.stream.getAudioTracks()[0]);
  window.pretend = { canvas, stream, end: () => {
    clearInterval(timer);
    stream.getVideoTracks()[0].onended?.();
  } };
  return stream;
}`;
