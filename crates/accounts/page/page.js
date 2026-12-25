const get = (id) => document.getElementById(id);
const wanted = new URLSearchParams(location.hash.slice(1));
// Keeps codes out of the address bar and the history.
history.replaceState(null, "", location.pathname);
const recovery = wanted.get("recover") ?? undefined;
const linking = wanted.has("key");
const request = wanted.get("agent");
let session;
// Whether the account has a name that is only theirs.
let named = true;

const NO_PASSKEY =
  `No passkey was used. If yours is on another device, open ${location.host} there, sign in, ` +
  "and choose “Use BeamSpeak on another device”.";
const NOT_MADE =
  "No passkey was made. If nothing opened, check that this device has a screen lock and a " +
  "password manager that is allowed to keep passkeys.";
const HAS_ONE = "This device already has a passkey for your account. Sign in with that.";

// Says what a failure of the passkey dialog means. Browsers have only one name
// for most, and hide the details in their own message.
function explain(error, cancelled) {
  if (error.name === "InvalidStateError") return new Error(HAS_ONE);
  if (error.name === "NotAllowedError") return new Error(`${cancelled} (${error.message})`);
  return error;
}

function show(id) {
  for (const section of document.querySelectorAll("section")) section.hidden = section.id !== id;
}

async function call(path, request = {}) {
  const response = await fetch(`/api/${path}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(request),
  });
  const answer = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(answer.error ?? "The account service is not working.");
  return answer;
}

// Asks the service for a challenge ahead of time. Browsers open the passkey
// dialog only right after a click, so nothing slow may come in between.
function prepare(path, request) {
  const FRESH = 4 * 60 * 1000;
  let asked, answer;
  const ask = () => {
    asked = Date.now();
    answer = call(path, request?.() ?? {});
    // Whoever clicks gets to see the problem.
    answer.catch(() => (asked = 0));
  };
  return {
    ask,
    // Each is good for one attempt.
    take() {
      if (!asked || Date.now() - asked > FRESH) ask();
      asked = 0;
      return answer;
    },
  };
}
const loggingIn = prepare("login");
const registering = prepare("register", () => ({ session, recovery }));

async function logIn() {
  const { ceremony, options } = await loggingIn.take();
  const publicKey = PublicKeyCredential.parseRequestOptionsFromJSON(options);
  const credential = await navigator.credentials.get({ publicKey }).catch((error) => {
    loggingIn.ask();
    throw explain(error, NO_PASSKEY);
  });
  ({ session, named } = await call("login/finish", { ceremony, credential: credential.toJSON() }));
}

async function register(name = "") {
  const { ceremony, options } = await registering.take();
  const publicKey = PublicKeyCredential.parseCreationOptionsFromJSON(options);
  if (name) publicKey.user.name = publicKey.user.displayName = name;
  const credential = await navigator.credentials.create({ publicKey }).catch((error) => {
    registering.ask();
    throw explain(error, NOT_MADE);
  });
  const request = { ceremony, name, credential: credential.toJSON() };
  ({ session, named } = await call("register/finish", request));
}

async function goOn() {
  if (!named) return chooseName("");
  if (request) return askConsent();
  if (!linking) return showAccount();
  const { go } = await call("approve", {
    session,
    key: wanted.get("key"),
    device: wanted.get("device") ?? "",
    return: wanted.get("return") ?? "",
  });
  show("done");
  location.replace(go);
}

// What an app asks for, to show it before and after signing in.
const asked = request && call("agents/ask", { request });
asked?.catch(() => {});

async function askConsent() {
  const [{ app, from, returns, local, server, agent }, { name }] =
    await Promise.all([asked, call("account", { session })]);
  document.querySelector(".app").textContent = app || "An app without a name";
  get("consent-server").textContent = server;
  const source = from
    ? `The app is from ${from}.`
    : "Nobody has checked that the app is what it says it is.";
  const target = local
    ? "It runs on this device. Allow it only if you just started this from there."
    : `Allowing it takes you to ${returns}.`;
  get("origin").textContent = `${source} ${target}`;
  get("agent").value = agent;
  get("owner").textContent = `@${name}/`;
  show("consent");
}

function chooseName(current) {
  get("new-name").value = current;
  show("naming");
  get("new-name").focus();
}

async function showAccount() {
  const account = await call("account", { session });
  get("who").textContent = account.name;
  get("id").textContent = account.id;
  list("passkeys", account.passkeys, "Remove");
  list("devices", account.devices, "Sign out");
  list("agents", account.agents, "Remove");
  get("servers").replaceChildren(...account.servers.map((url) => {
    const row = document.createElement("li");
    const link = document.createElement("a");
    link.href = url;
    link.textContent = `Open ${new URL(url).host}`;
    row.append(link);
    return row;
  }));
  show("account");
  registering.ask();
}

function list(kind, items, action) {
  get(kind).replaceChildren(...items.map(({ id, name, added }) => {
    const row = document.createElement("li");
    const label = document.createElement("span");
    const date = document.createElement("small");
    const button = document.createElement("button");
    label.textContent = `${name} `;
    date.textContent = `since ${new Date(added * 1000).toLocaleDateString()}`;
    button.textContent = action;
    button.setAttribute("aria-label", `${action} ${name}`);
    button.hidden = kind === "passkeys" && items.length === 1;
    listen(button, "click", async () => {
      if (!confirm(`${action} ${name}?`)) return;
      await call(`${kind}/remove`, { session, id });
      await showAccount();
    });
    label.append(date);
    row.append(label, button);
    return row;
  }));
}

// Runs one thing at a time, and says what went wrong. The page must stay usable
// meanwhile, because password managers put their dialogs into it.
let busy = false;
function listen(element, event, action) {
  element.addEventListener(event, async (event) => {
    event.preventDefault();
    get("problem").textContent = "";
    if (busy) return;
    busy = true;
    try {
      await action();
    } catch (error) {
      get("problem").textContent = error.message;
    } finally {
      busy = false;
    }
  });
}

// Says early whether a name is free, so that the click on the button needs no
// answer from the service before the passkey dialog.
let checked;
async function check(name) {
  await call("name", { name });
  checked = name;
}
let typing;
get("name").addEventListener("input", () => {
  clearTimeout(typing);
  typing = setTimeout(async () => {
    const name = get("name").value.trim();
    const problem = name.length < 2 ? "" : await check(name).then(() => "", (error) => error.message);
    if (name === get("name").value.trim()) get("problem").textContent = problem;
  }, 300);
});

listen(get("login"), "click", async () => {
  await logIn();
  await goOn();
});
listen(get("new"), "submit", async () => {
  const name = get("name").value.trim();
  if (!recovery && name !== checked) await check(name);
  await register(recovery ? "" : name);
  await goOn();
});
listen(get("rename"), "submit", async () => {
  await call("name", { session, name: get("new-name").value.trim() });
  named = true;
  await goOn();
});
listen(get("allow"), "submit", async () => {
  const { go } = await call("agents/allow", { session, request, agent: get("agent").value.trim() });
  show("done");
  location.replace(go);
});
listen(get("deny"), "click", async () => {
  const { go } = await call("agents/deny", { request });
  location.replace(go);
});
listen(get("change-name"), "click", () => chooseName(get("who").textContent));
listen(get("add"), "click", async () => {
  await register();
  await showAccount();
});
listen(get("add-device"), "click", async () => {
  const { link, picture } = await call("devices/add", { session });
  const svg = new DOMParser().parseFromString(picture, "image/svg+xml").documentElement;
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "The link as a QR code");
  get("picture").replaceChildren(svg);
  get("link").value = link;
  get("addition").hidden = false;
});
listen(get("link"), "focus", () => get("link").select());

if (linking) {
  const device = wanted.get("device") || "this device";
  const site = device.startsWith("Browser at ") && device.slice("Browser at ".length);
  get("purpose").textContent = site ? `Sign in to ${site}.` : `Sign in to the BeamSpeak app: ${device}.`;
  if (wanted.has("invited")) {
    get("purpose").textContent = `You are invited to ${site || "a BeamSpeak server"}.`;
    get("name-label").textContent = "Choose a name for your account.";
    get("login").textContent = "I already have an account";
    get("purpose").after(get("new"));
    get("or").after(get("login"));
    get("login").classList.remove("primary");
    get("create").classList.add("primary");
  }
  const name = (wanted.get("name") ?? "").replace(/[^A-Za-z0-9_-]/g, "");
  get("name").value = name;
  if (name) check(name).catch(() => {});
}
asked?.then(
  ({ app, server }) => {
    get("purpose").textContent = `${app || "An app"} wants to use ${server} for you. Sign in to decide.`;
  },
  (error) => (get("problem").textContent = error.message),
);
if (recovery) {
  get("purpose").textContent = "Make a passkey on this device to use your account here.";
  get("login").hidden = get("or").hidden = get("name").hidden = get("name-label").hidden = true;
  get("create").textContent = "Make a passkey";
}
show("start");
if (!window.PublicKeyCredential?.parseRequestOptionsFromJSON) {
  get("problem").textContent = "This browser is too old for passkeys, or is part of another app. Open this page in your usual browser.";
} else {
  loggingIn.ask();
  registering.ask();
}
