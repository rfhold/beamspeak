import { DatabaseSync } from "node:sqlite";

// What a server's store has for this key, or undefined.
export function stored(file, key) {
  const store = new DatabaseSync(file, { readOnly: true });
  try {
    const found = store.prepare("SELECT value FROM entries WHERE key = ?").get(key);
    return found && Buffer.from(found.value).toString();
  } finally {
    store.close();
  }
}
