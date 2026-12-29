// What browsers do with files. The numbers are those of crates/core/src/files.rs.
const PIXELS = 960;
const BYTES = 256 * 1024;

const bytes = async (blob) => new Uint8Array(await blob.arrayBuffer());

function event(target, name) {
  return new Promise((resolve, reject) => {
    target.addEventListener(name, resolve, { once: true });
    target.addEventListener("error", () => reject(new Error("unreadable")), { once: true });
    setTimeout(() => reject(new Error("too slow")), 10000);
  });
}

// In a new canvas, with its longer side no longer than this.
function shrink(source, width, height, most) {
  const scale = Math.min(1, most / Math.max(width, height));
  const canvas = document.createElement("canvas");
  canvas.width = Math.max(1, Math.round(width * scale));
  canvas.height = Math.max(1, Math.round(height * scale));
  canvas.getContext("2d").drawImage(source, 0, 0, canvas.width, canvas.height);
  return canvas;
}

async function draw(source, width, height) {
  const canvas = shrink(source, width, height, PIXELS);
  const context = canvas.getContext("2d");
  // Behind what is transparent.
  context.globalCompositeOperation = "destination-over";
  context.fillStyle = "#fff";
  context.fillRect(0, 0, canvas.width, canvas.height);
  for (const quality of [0.8, 0.6, 0.4, 0.2]) {
    const blob = await new Promise((resolve) => canvas.toBlob(resolve, "image/jpeg", quality));
    if (blob && blob.size <= BYTES) return bytes(blob);
  }
}

// Firefox makes no bitmaps of photos that begin as those of cameras do.
async function decode(blob, use) {
  const picture = new Image();
  picture.src = URL.createObjectURL(blob);
  try {
    await picture.decode();
    return await use(picture, picture.naturalWidth, picture.naturalHeight);
  } finally {
    URL.revokeObjectURL(picture.src);
  }
}

// The colors of a picture that someone sent.
export async function pixels(data, most) {
  // Whatever it is, that lets nothing but pictures be drawn.
  return decode(new Blob([data], { type: "image/jpeg" }), (picture, width, height) => {
    const canvas = shrink(picture, width, height, most);
    const { data } = canvas.getContext("2d").getImageData(0, 0, canvas.width, canvas.height);
    return { width: canvas.width, height: canvas.height, data: new Uint8Array(data.buffer) };
  });
}

async function look(file) {
  const kind = file.type.split("/")[0];
  if (kind === "image" && file.type !== "image/svg+xml") {
    return decode(file, async (picture, width, height) => (
      { width, height, preview: await draw(picture, width, height) }));
  }
  if (kind !== "video" && kind !== "audio") return {};
  const player = document.createElement(kind);
  const url = URL.createObjectURL(file);
  try {
    Object.assign(player, { muted: true, preload: "auto", playsInline: true, src: url });
    await event(player, kind === "video" ? "loadeddata" : "loadedmetadata");
    const seconds = Number.isFinite(player.duration) ? player.duration : 0;
    const known = { duration: Math.round(seconds * 1000) };
    if (kind === "audio") return known;
    const { videoWidth: width, videoHeight: height } = player;
    // The first picture is often black.
    player.currentTime = Math.min(1, seconds / 10);
    await event(player, "seeked");
    return { ...known, width, height, preview: await draw(player, width, height) };
  } finally {
    player.removeAttribute("src");
    player.load();
    URL.revokeObjectURL(url);
  }
}

// Everything there is to say about a file that the user wants to send.
export async function read(file) {
  // Not every browser can show every kind.
  const known = await look(file).catch(() => ({}));
  return { width: 0, height: 0, duration: 0, ...known, data: await bytes(file) };
}

export function link(data, type) {
  return URL.createObjectURL(new Blob([data], { type }));
}

export function unlink(url) {
  URL.revokeObjectURL(url);
}

export function save(url, name) {
  const anchor = document.createElement("a");
  anchor.href = url;
  anchor.download = name;
  anchor.click();
}

export function pick(take) {
  const input = document.createElement("input");
  input.type = "file";
  input.multiple = true;
  input.addEventListener("change", () => take([...input.files]));
  input.click();
}

// Takes what is dropped or pasted anywhere on the page.
export function accept(take) {
  const page = document.documentElement;
  const has = (transfer) => transfer?.types.includes("Files");
  const over = (is) => page.classList.toggle("dropping", is);
  page.addEventListener("dragover", (event) => {
    if (!has(event.dataTransfer)) return;
    event.preventDefault();
    over(true);
  });
  page.addEventListener("dragleave", (event) => {
    if (!event.relatedTarget) over(false);
  });
  page.addEventListener("drop", (event) => {
    if (!has(event.dataTransfer)) return;
    // Or the browser leaves this page to open it.
    event.preventDefault();
    over(false);
    take([...event.dataTransfer.files]);
  });
  page.addEventListener("paste", (event) => {
    const { clipboardData: transfer } = event;
    // Office programs add a picture of the text.
    if (!has(transfer) || transfer.types.includes("text/plain")) return;
    event.preventDefault();
    take([...transfer.files]);
  });
}

let watcher;
// Tells of elements that come into view, or nearly.
export function on_view(see) {
  watcher = new IntersectionObserver((entries) => {
    for (const { isIntersecting, target } of entries) if (isIntersecting) see(target);
  }, { rootMargin: "400px" });
}

export function watch(element) {
  watcher?.observe(element);
}
