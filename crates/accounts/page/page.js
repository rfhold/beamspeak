const get = (id) => document.getElementById(id);
const wanted = new URLSearchParams(location.hash.slice(1));
// Keeps codes out of the address bar and the history.
history.replaceState(null, "", location.pathname);
const recovery = wanted.get("recover") ?? undefined;
const linking = wanted.has("key");
const request = wanted.get("agent");
let contact = wanted.get("contact");
let leaving = wanted.has("delete");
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
  if (leaving) return askDeletion();
  if (contact) return show("befriend");
  if (!linking) return showAccount();
  const { go } = await call("approve", {
    session,
    key: wanted.get("key"),
    device: wanted.get("device") ?? "",
    return: wanted.get("return") ?? "",
  });
  show("done");
  // Browsers may open an app only after a click.
  if (!/^https?:/.test(go)) {
    get("back").href = go;
    get("back").hidden = false;
  }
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

// Whose link it is that led here.
const owner = contact && call("contacts/visit", { code: contact });
owner?.then(
  ({ name }) => {
    for (const place of document.querySelectorAll(".contact")) place.textContent = `@${name}`;
    get("purpose").textContent = `Sign in to become a contact of @${name}.`;
  },
  (error) => {
    contact = undefined;
    get("problem").textContent = error.message;
  },
);

function draw(place, picture) {
  const svg = new DOMParser().parseFromString(picture, "image/svg+xml").documentElement;
  svg.setAttribute("role", "img");
  svg.setAttribute("aria-label", "The link as a QR code");
  get(place).replaceChildren(svg);
}

// Makes a new link if `on`, and ends the last one if not.
async function showContact(on) {
  const { link, picture } = await call("contacts/link", { session, on });
  get("contact").hidden = !link;
  get("show-contact").hidden = !!link;
  if (!link) return;
  draw("contact-picture", picture);
  get("contact-link").value = link;
}

function chooseName(current) {
  get("new-name").value = current;
  show("naming");
  get("new-name").focus();
}

async function askDeletion() {
  const { name } = await call("account", { session });
  get("leaving").textContent = `@${name}`;
  get("confirmation").value = "";
  show("deletion");
  get("confirmation").focus();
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
  await showContact();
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

// Whether each name that was asked about is free. The answer comes early, so
// that the click on the button needs none before the passkey dialog.
const free = new Map();
const typed = () => get("name").value.trim();
async function check(name) {
  if (!free.has(name)) free.set(name, (await call("name", { name })).free);
}

// Says what the button will do.
function explainButton() {
  if (recovery) return (get("go").textContent = "Make a passkey");
  const name = typed();
  const known = name && free.get(name);
  get("go").textContent = known === true ? `Create account @${name}`
    : known === false ? `Sign in as @${name}`
    : name ? "Continue" : "Sign in with a passkey";
  get("meaning").textContent = known === true ? "Nobody has this name yet."
    : known === false ? "This name is taken. If it is not yours, choose another one."
    : "Leave it empty to choose from your passkeys.";
}
let typing;
get("name").addEventListener("input", () => {
  clearTimeout(typing);
  get("problem").textContent = "";
  explainButton();
  typing = setTimeout(async () => {
    const name = typed();
    const problem = name.length < 2 ? "" : await check(name).then(() => "", (error) => error.message);
    if (name !== typed()) return;
    get("problem").textContent = problem;
    explainButton();
  }, 300);
});

listen(get("enter"), "submit", async () => {
  const name = recovery ? "" : typed();
  if (name && !free.has(name)) {
    await check(name);
    explainButton();
    // Nobody gets an account by a typing mistake.
    if (free.get(name)) return;
  }
  if (recovery || (name && free.get(name))) {
    // Someone may take it meanwhile.
    free.delete(name);
    await register(name);
  } else {
    await logIn();
  }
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
listen(get("leave"), "click", askDeletion);
listen(get("stay"), "click", async () => {
  leaving = false;
  await showAccount();
});
listen(get("delete"), "submit", async () => {
  await call("delete", { session, name: get("confirmation").value.trim().replace(/^@/, "") });
  session = undefined;
  show("deleted");
});
listen(get("change-name"), "click", () => chooseName(get("who").textContent));
listen(get("add"), "click", async () => {
  await register();
  await showAccount();
});
listen(get("add-device"), "click", async () => {
  const { link, picture } = await call("devices/add", { session });
  draw("picture", picture);
  get("link").value = link;
  get("addition").hidden = false;
});
for (const id of ["link", "contact-link"]) listen(get(id), "focus", () => get(id).select());
listen(get("show-contact"), "click", () => showContact(true));
listen(get("new-contact"), "click", async () => {
  if (confirm("The link that you have now stops working.")) await showContact(true);
});
listen(get("end-contact"), "click", async () => {
  if (confirm("The link that you have now stops working.")) await showContact(false);
});
listen(get("ask"), "click", async () => {
  await call("contacts/visit", { session, code: contact });
  contact = undefined;
  show("asked");
});
for (const id of ["ignore", "to-account"]) {
  listen(get(id), "click", async () => {
    contact = undefined;
    await showAccount();
  });
}

if (linking) {
  const device = wanted.get("device") || "this device";
  const site = device.startsWith("Browser at ") && device.slice("Browser at ".length);
  get("purpose").textContent = site ? `Sign in to ${site}.` : `Sign in to the BeamSpeak app: ${device}.`;
  if (wanted.has("invited")) {
    get("purpose").textContent = `You are invited to ${site || "a BeamSpeak server"}.`;
  }
  const name = (wanted.get("name") ?? "").replace(/[^A-Za-z0-9_-]/g, "");
  get("name").value = name;
  if (name) check(name).then(explainButton, () => {});
}
asked?.then(
  ({ app, server }) => {
    get("purpose").textContent = `${app || "An app"} wants to use ${server} for you. Sign in to decide.`;
  },
  (error) => (get("problem").textContent = error.message),
);
if (leaving) get("purpose").textContent = "Sign in to delete your account.";
if (recovery) {
  get("purpose").textContent = "Make a passkey on this device to use your account here.";
  get("name").hidden = get("name-label").hidden = get("meaning").hidden = true;
}
explainButton();
show("start");
if (!recovery) get("name").focus();
if (!window.PublicKeyCredential?.parseRequestOptionsFromJSON) {
  get("problem").textContent = "This browser is too old for passkeys, or is part of another app. Open this page in your usual browser.";
} else {
  loggingIn.ask();
  registering.ask();
}
