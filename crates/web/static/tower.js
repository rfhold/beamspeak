import init from "./beamspeak-spatial.js";
import { start } from "./identity.js";

const problem = document.getElementById("problem");
const view = document.getElementById("view");
// These get a thumbstick and a text field.
document.body.classList.toggle("touch", matchMedia("(pointer: coarse)").matches);

function fail(why) {
  problem.textContent = why;
  problem.className = "";
  problem.hidden = false;
}

// Browsers that hide what hardware they run on also claim a pixel density that
// the canvas does not have. Pointing would be off by as much.
async function correctDensity() {
  const actual = await new Promise((resolve) => {
    const observer = new ResizeObserver(([entry]) => {
      observer.disconnect();
      resolve(entry.devicePixelContentBoxSize?.[0].inlineSize / entry.contentRect.width);
    });
    try {
      observer.observe(view, { box: "device-pixel-content-box" });
    } catch {
      resolve(devicePixelRatio); // Safari cannot tell, but does not hide it either.
    }
  });
  const correction = actual / devicePixelRatio;
  // Sizes are rounded to whole pixels.
  if (!(Math.abs(correction - 1) > 0.01)) return;
  const { get } = Object.getOwnPropertyDescriptor(window, "devicePixelRatio");
  Object.defineProperty(window, "devicePixelRatio", { get: () => get.call(window) * correction });
}

// Browsers limit the size of pictures, and those that hide what hardware they
// run on claim a low limit. Beyond it, this draws fewer pixels and enlarges them.
const gl = document.createElement("canvas").getContext("webgl2");
const limit = gl?.getParameter(gl.MAX_TEXTURE_SIZE);
gl?.getExtension("WEBGL_lose_context")?.loseContext();
function fit() {
  const pixels = Math.max(innerWidth, innerHeight) * devicePixelRatio;
  const scale = Math.max(1, pixels / (limit - 8));
  view.style.width = `${innerWidth / scale}px`;
  view.style.height = `${innerHeight / scale}px`;
  view.style.transform = `scale(${scale})`;
}

if (gl) {
  await correctDensity();
  fit();
  addEventListener("resize", fit);
  addEventListener("error", ({ message }) => fail(`The tower stopped working: ${message}`));
  try {
    await start(init);
    if (problem.textContent === "Loading the tower") problem.hidden = true;
  } catch (error) {
    fail(`The tower failed to load: ${error}`);
  }
} else {
  fail("The tower needs WebGL, which is turned off in this browser. The plain client works without.");
}
