import { elements } from "./dom";
import { Pipeline } from "./elide";
import { linkFindings, renderResult } from "./render";
import "./style.css";

const el = elements;

const pipeline = new Pipeline(() => ({
  patterns: el.optPatterns.checked,
  dictionaries: el.optDictionaries.checked,
}));

// A source change means the next redaction rebuilds from the new options.
el.optPatterns.addEventListener("change", () => pipeline.invalidate());
el.optDictionaries.addEventListener("change", () => pipeline.invalidate());

async function run(): Promise<void> {
  if (el.runBtn.disabled) return;
  el.runBtn.disabled = true;
  el.status.textContent = "Redacting…";
  const t0 = performance.now();
  try {
    const input = el.input.value;
    const res = await pipeline.redact(input);
    const ms = Math.round(performance.now() - t0);
    const findings = res.entities.filter((e) => !e.dropped);
    renderResult(input, res.redacted, findings);
    el.status.textContent = `Redacted in ${ms} ms`;
  } catch (err) {
    el.status.textContent = `Redaction failed: ${err}`;
    console.error(err);
  } finally {
    el.runBtn.disabled = false;
  }
}

// ⌘ Enter on a Mac, Ctrl Enter elsewhere, redacts from anywhere on the page.
const mac = /Mac|iPhone|iPad/.test(navigator.platform);
const kbd = el.runBtn.querySelector("kbd");
if (kbd && !mac) kbd.textContent = "Ctrl Enter";
document.addEventListener("keydown", (event) => {
  if (event.key === "Enter" && (mac ? event.metaKey : event.ctrlKey)) {
    event.preventDefault();
    void run();
  }
});

el.runBtn.addEventListener("click", () => void run());
linkFindings();
el.status.textContent = "Ready";
el.runBtn.disabled = false;
void run();
