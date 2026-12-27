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

// The fixture uses ordinary SQLite so this checks the chat protocol itself.
export function contains(file, text) {
  const store = new DatabaseSync(file, { readOnly: true });
  try {
    return !!store.prepare("SELECT 1 FROM entries WHERE instr(value, ?) > 0 LIMIT 1").get(Buffer.from(text));
  } finally {
    store.close();
  }
}
