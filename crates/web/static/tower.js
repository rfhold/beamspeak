import init from "./beamspeak-spatial.js";

const problem = document.getElementById("problem");
try {
  await init();
  if (problem.textContent === "Loading the tower") problem.hidden = true;
} catch (error) {
  problem.textContent = `The tower failed to load: ${error}`;
}
