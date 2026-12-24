import init from "./beamspeak_web.js";

init().catch((error) => {
  document.getElementById("problem").textContent = `BeamSpeak failed to load: ${error}`;
});
