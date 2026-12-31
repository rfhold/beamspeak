import init from "./beamspeak_web.js";
import { start } from "./identity.js";

start(init).catch((error) => {
  document.getElementById("welcome").className = "";
  document.getElementById("problem").textContent = `BeamSpeak failed to load: ${error}`;
  document.getElementById("recovery").hidden = false;
  document.getElementById("retry").onclick = () => location.reload();
});
