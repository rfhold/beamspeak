const name = "beamspeak.identity";
const prefix = "protected-v1:";
const additionalData = new TextEncoder().encode(`${location.origin}:beamspeak.identity:ed25519:v1`);
const damaged = "The saved BeamSpeak identity is missing or damaged.";

async function seal(seed) {
  const key = await crypto.subtle.generateKey({ name: "AES-GCM", length: 256 }, false, ["encrypt", "decrypt"]);
  const iv = crypto.getRandomValues(new Uint8Array(12));
  const credential = crypto.getRandomValues(new Uint8Array(64));
  credential.set(seed);
  try {
    const ciphertext = await crypto.subtle.encrypt({ name: "AES-GCM", iv, additionalData }, key, credential);
    return { key, iv, ciphertext };
  } finally {
    credential.fill(0);
  }
}

// Only a brand new database can acquire a record. Schema and record commit together.
function open(candidate) {
  return new Promise((resolve, reject) => {
    const request = indexedDB.open(name, 1);
    request.onupgradeneeded = () => {
      if (!candidate) {
        request.transaction.abort();
        reject(new Error(damaged));
        return;
      }
      request.result.createObjectStore("device").add(candidate, "identity");
    };
    request.onerror = () => reject(request.error);
    request.onsuccess = () => resolve(request.result);
  });
}

async function read(candidate) {
  const db = await open(candidate);
  try {
    return await new Promise((resolve, reject) => {
      const tx = db.transaction("device");
      const request = tx.objectStore("device").get("identity");
      tx.oncomplete = () => resolve(request.result);
      tx.onabort = () => reject(tx.error);
    });
  } finally {
    db.close();
  }
}

async function unlock() {
  const saved = localStorage.getItem(name);
  let legacy;
  if (saved !== null && !saved.startsWith(prefix)) {
    if (!/^[0-9a-f]{64}$/i.test(saved)) throw new Error(damaged);
    legacy = Uint8Array.from(saved.match(/../g), (pair) => parseInt(pair, 16));
  }

  const fresh = saved === null && localStorage.getItem("beamspeak.room") === null;
  const initial = legacy ?? (fresh ? crypto.getRandomValues(new Uint8Array(32)) : null);
  try {
    const record = await read(initial && await seal(initial));
    const { key, iv, ciphertext } = record ?? {};
    if (!(key instanceof CryptoKey) || key.extractable || key.algorithm.name !== "AES-GCM" ||
        key.algorithm.length !== 256 || !(iv instanceof Uint8Array) || iv.length !== 12 ||
        !(ciphertext instanceof ArrayBuffer) || ciphertext.byteLength !== 80) throw new Error(damaged);
    const marker = prefix + btoa(String.fromCharCode(...iv));
    if (saved?.startsWith(prefix) && saved !== marker) throw new Error(damaged);

    // Verify the committed copy before replacing the legacy hex seed. The marker
    // also prevents an older client from generating another identity on downgrade.
    const seed = new Uint8Array(await crypto.subtle.decrypt({ name: "AES-GCM", iv, additionalData }, key, ciphertext));
    if (legacy && !legacy.every((byte, i) => byte === seed[i])) throw new Error("Conflicting BeamSpeak identities.");
    if (localStorage.getItem(name) !== saved) throw new Error("The saved identity changed. Reload this page.");
    if (saved !== marker) localStorage.setItem(name, marker);
    return seed;
  } finally {
    initial?.fill(0);
  }
}

let pending;
let started = false;

export async function start(init) {
  if (started) throw new Error("BeamSpeak already started.");
  started = true;
  if (!crypto.subtle || !navigator.locks) throw new Error("Secure device storage requires HTTPS or localhost.");
  pending = await navigator.locks.request(name, unlock);
  try {
    await init();
  } finally {
    pending?.fill(0);
    pending = undefined;
  }
}

export function takeIdentity() {
  if (!pending) throw new Error("The device identity is unavailable.");
  const seed = pending;
  pending = undefined;
  return seed;
}
