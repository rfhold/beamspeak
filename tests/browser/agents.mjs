import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { launch } from "./chrome.mjs";
import { until } from "./firefox.mjs";

const app = readFileSync(new URL("../../crates/server/src/mcp/agents.html", import.meta.url), "utf8");
const browser = await launch(process.argv[2], ["--mute-audio"]);
try {
  const page = await browser.page("data:text/html,<iframe width=340 height=800></iframe>");
  await page.eval(`{
    const frame = document.querySelector("iframe");
    const agents = ["echo"];
    const roster = () => ({structuredContent:{agents,channels:["lobby","#extra","two words"]}});
    window.calls = [];
    window.el = id => frame.contentDocument.getElementById(id);
    const send = data => frame.contentWindow.postMessage({jsonrpc:"2.0", ...data}, "*");
    addEventListener("message", ({data:{id,method,params}}) => {
      if (method === "ui/initialize") send({id,result:{hostContext:{theme:"dark"}}});
      if (method === "ui/notifications/initialized") {
        send({method:"ui/notifications/tool-input",params:{arguments:{server:"office"}}});
        send({method:"ui/notifications/tool-result",params:roster()});
      }
      if (method !== "tools/call") return;
      calls.push(params);
      const name = params.arguments.name;
      if (name === "reserved") return send({id,result:{isError:true,content:[{text:"Reserved name"}]}});
      if (params.name === "create_agent") agents.push(name);
      if (params.name === "delete_agent") agents.splice(agents.indexOf(name),1);
      send({id,result:roster()});
    });
    frame.srcdoc = ${JSON.stringify(app)};
  }`);
  const wait = cmd => until(cmd, () => page.eval(`el("command")?.value === ${JSON.stringify(cmd)} && !el("status").textContent`));
  await wait("/office:bind echo mentions office");
  assert.equal(await page.eval("calls.length"), 0);
  await page.eval(`el("name").value = "Scout"; el("create").requestSubmit()`);
  await until("created", () => page.eval(`el("status").textContent === "scout created."`));
  assert.equal(await page.eval(`el("command").value`), "/office:bind scout mentions office");
  await page.eval(`el("source").value = "##extra"; el("source").onchange()`);
  assert.equal(await page.eval(`el("command").value`), "/office:bind scout ##extra office");
  await page.eval(`el("operation").value = "unbind"; el("source").value = "#two words"; el("source").onchange()`);
  assert.equal(await page.eval(`el("command").value`), '/office:unbind scout "#two words" office');
  await page.eval(`el("delete").click(); el("cancel").click()`);
  assert.equal(await page.eval(`calls.some(c => c.name === "delete_agent")`), false);
  await page.eval(`el("delete").click(); el("permanent").click()`);
  await until("deleted", () => page.eval(`el("status").textContent === "scout deleted."`));
  assert.equal(await page.eval(`el("agents").textContent`), "echo");
  await page.eval(`el("name").value = "reserved"; el("create").requestSubmit()`);
  await until("error", () => page.eval(`el("status").textContent === "Reserved name"`));
  assert.equal(await page.eval(`el("command").ownerDocument.body.scrollWidth <= 340`), true);
} finally {
  await browser.close();
}
