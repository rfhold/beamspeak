const Recognition = window.SpeechRecognition ?? window.webkitSpeechRecognition;
let current;
window.addEventListener("pagehide", abort);

export function supported() {
  return typeof Recognition?.available === "function" && "processLocally" in Recognition.prototype;
}

export function listening(capture) {
  return current?.capture === capture;
}

export function abort() {
  const old = current;
  current = undefined;
  old?.recognizer?.abort();
}

export async function transcribe(capture, report) {
  abort();
  const session = current = { capture };
  const fail = () => {
    if (current !== session || session.failed) return;
    session.failed = true;
    session.recognizer?.abort();
    session.recognizer = undefined;
    report("", true);
  };
  const lang = navigator.language;
  try {
    const status = await Recognition.available({ langs: [lang], processLocally: true });
    if (current !== session) return;
    if (status !== "available") return fail();
    const mic = session.recognizer = new Recognition();
    mic.lang = lang;
    mic.continuous = true;
    mic.interimResults = true;
    mic.processLocally = true;
    if (mic.processLocally !== true) return fail();
    mic.onresult = ({ results, resultIndex }) => {
      if (current !== session || session.failed) return;
      for (let i = resultIndex; i < results.length; i++) {
        const result = results[i];
        if (result[0]?.transcript) report(result[0].transcript, result.isFinal);
      }
    };
    mic.onerror = mic.onend = fail;
    mic.start();
  } catch {
    queueMicrotask(fail);
  }
}
