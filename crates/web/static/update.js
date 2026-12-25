// Keeps the client on the device, and says when there is a new version.

const HALF_HOUR = 30 * 60 * 1000;

const box = document.createElement("div");
box.id = "update";
box.hidden = true;
box.setAttribute("role", "status");
const words = document.createElement("span");
const dots = document.createElement("i");
dots.className = "progress";
const refresh = document.createElement("button");
refresh.className = "primary";
refresh.textContent = "Refresh";
const later = document.createElement("button");
later.textContent = "Later";
box.append(words, dots, refresh, later);
document.body.append(box);

function show(text, ready) {
  words.textContent = text;
  dots.hidden = ready;
  refresh.hidden = later.hidden = !ready;
  box.hidden = false;
}

function follow(registration, worker) {
  // The first time, there is nothing to replace.
  if (!worker || !registration.active) return;
  const look = () => {
    if (worker.state === "installing") {
      dots.style.setProperty("--done", 0);
      show("Downloading a new version", false);
    } else if (worker.state === "installed") {
      show("A new version is ready", true);
    } else if (worker.state === "redundant") {
      // It failed, and is tried again later.
      box.hidden = true;
    }
  };
  worker.addEventListener("statechange", look);
  look();
}

async function start() {
  // The page itself comes first.
  if (document.readyState !== "complete") await new Promise((resolve) => addEventListener("load", resolve));
  const registration = await navigator.serviceWorker.register("sw.js", { updateViaCache: "none" });
  navigator.serviceWorker.addEventListener("message", ({ data }) => {
    if (data.progress) dots.style.setProperty("--done", data.progress);
  });
  registration.addEventListener("updatefound", () => follow(registration, registration.installing));
  follow(registration, registration.waiting ?? registration.installing);
  later.addEventListener("click", () => (box.hidden = true));
  refresh.addEventListener("click", () => {
    const { waiting } = registration;
    // Another window may have done it already.
    if (!waiting) return location.reload();
    waiting.addEventListener("statechange", () => waiting.state === "activated" && location.reload());
    waiting.postMessage("use");
  });
  let checked = Date.now();
  const check = () => {
    if (document.hidden || Date.now() - checked < HALF_HOUR) return;
    checked = Date.now();
    registration.update().catch(() => {});
  };
  setInterval(check, 60 * 1000);
  document.addEventListener("visibilitychange", check);
}

// Without it, everything works but takes longer to open.
if ("serviceWorker" in navigator) start().catch((error) => console.warn("no updates in the background:", error));
