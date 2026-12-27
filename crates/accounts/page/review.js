const get = (id) => document.getElementById(id);
const wanted = new URLSearchParams(location.hash.slice(1));
history.replaceState(null, "", location.pathname);
let session;

function show(id) {
  for (const section of document.querySelectorAll("section")) section.hidden = section.id !== id;
  get("problem").textContent = "";
}

async function call(path, body) {
  const response = await fetch(`/api/${path}`, {
    method: "POST",
    headers: { "content-type": "application/json" },
    body: JSON.stringify(body),
    redirect: "error",
  });
  const result = await response.json();
  if (!response.ok) throw new Error(result.error ?? "The review service is unavailable.");
  return result;
}

function submit(form, action) {
  get(form).onsubmit = async (event) => {
    event.preventDefault();
    const button = event.currentTarget.querySelector("button");
    if (button.disabled) return;
    button.disabled = true;
    get("problem").textContent = "";
    try {
      await action();
    } catch (error) {
      get("problem").textContent = error.message;
    } finally {
      button.disabled = false;
    }
  };
}

if (wanted.has("delete")) get("purpose").textContent = "Sign in to delete @Reviewer.";
else if (wanted.has("key")) get("purpose").textContent =
  `Sign in as @Reviewer on ${wanted.get("device") || "this device"}.`;

submit("enter", async () => {
  const code = get("code").value;
  get("code").value = "";
  ({ session } = await call("review", { code }));
  if (wanted.has("delete")) return show("deletion");
  if (!wanted.has("key")) return show("account");
  const { go } = await call("approve", {
    session, key: wanted.get("key"), device: wanted.get("device") ?? "", return: wanted.get("return") ?? "",
  });
  session = undefined;
  show("done");
  if (go.startsWith("io.beamspeak:")) {
    get("back").href = go;
    get("back").hidden = false;
  }
  location.replace(go);
});

get("leave").onclick = () => show("deletion");
get("stay").onclick = () => show("account");
submit("delete", async () => {
  await call("delete", { session, name: get("confirmation").value.trim().replace(/^@/, "") });
  session = undefined;
  show("deleted");
});
