// Rendering the redaction result into the page.

import type { Entity } from "@nvisy/elide";
import { elements } from "./dom";

/** A finding with where it sits in the input's bytes and what replaced it. */
type Finding = {
  entity: Entity;
  start: number;
  end: number;
  /** The text written in its place, when it could be told apart. */
  replacement?: string;
};

/** Words a label spells as an acronym. */
const ACRONYMS = new Set(["url", "ip", "iban", "ssn", "vin", "mac", "nhs", "swift", "bic"]);

/** `email_address` as "Email address", `ip_address` as "IP address". */
function labelName(label: string): string {
  const words = label
    .split("_")
    .map((word) => (ACRONYMS.has(word) ? word.toUpperCase() : word));
  const name = words.join(" ");
  return name.charAt(0).toUpperCase() + name.slice(1);
}

/** How many of three dots a confidence fills. */
function dotsFor(confidence: number): number {
  return confidence >= 0.75 ? 3 : confidence >= 0.45 ? 2 : 1;
}

/**
 * The redacted text split around each finding's replacement: the text between
 * findings is kept as it was, so walking the output past each kept stretch
 * leaves what was written in place of each finding. `null` when the output
 * cannot be lined up that way (findings that touch, or text that moved).
 */
function lineUp(
  input: Uint8Array,
  redacted: string,
  findings: Finding[],
): (string | number)[] | null {
  const decode = (from: number, to: number) =>
    new TextDecoder().decode(input.subarray(from, to));
  const pieces: (string | number)[] = [];
  let at = 0;
  let previous = 0;
  for (const [index, finding] of findings.entries()) {
    const kept = decode(previous, finding.start);
    if (!redacted.startsWith(kept, at)) return null;
    pieces.push(kept);
    at += kept.length;
    const next = findings[index + 1];
    const after = decode(finding.end, next ? next.start : input.length);
    const end = next
      ? after.length > 0
        ? redacted.indexOf(after, at)
        : -1
      : redacted.length - after.length;
    if (end < at || (!next && !redacted.endsWith(after))) return null;
    finding.replacement = redacted.slice(at, end);
    pieces.push(index);
    at = end;
    previous = finding.end;
  }
  pieces.push(redacted.slice(at));
  return pieces;
}

/** Show `redacted`, each finding's replacement marked, and the findings. */
export function renderResult(input: string, redacted: string, entities: Entity[]): void {
  const spans: Finding[] = entities.flatMap((entity) =>
    entity.location.kind === "text"
      ? [{ entity, start: entity.location.start, end: entity.location.end }]
      : [],
  );
  spans.sort((a, b) => a.start - b.start);
  // One overlapping the one before has no stretch of its own to mark.
  const findings: Finding[] = [];
  for (const span of spans) {
    const last = findings.at(-1);
    if (!last || span.start >= last.end) findings.push(span);
  }

  const bytes = new TextEncoder().encode(input);
  const pieces = lineUp(bytes, redacted, findings);
  const { output } = elements;
  output.replaceChildren();
  if (pieces) {
    for (const piece of pieces) {
      if (typeof piece === "string") {
        output.append(piece);
      } else {
        const finding = findings[piece]!;
        const mark = document.createElement("mark");
        mark.className = "redaction";
        mark.dataset.finding = String(piece);
        mark.textContent = finding.replacement ?? "";
        mark.title = labelName(finding.entity.label);
        output.append(mark);
      }
    }
  } else {
    output.textContent = redacted;
  }
  renderFindings(findings);
}

function renderFindings(findings: Finding[]): void {
  const { findingsBody, findingsPanel, findingsTitle, noFindings } = elements;
  findingsBody.replaceChildren();
  findingsTitle.textContent =
    findings.length === 1 ? "1 finding" : `${findings.length} findings`;
  for (const [index, { entity, replacement }] of findings.entries()) {
    const row = document.createElement("li");
    row.className =
      "finding grid grid-cols-[1fr_auto] items-baseline gap-x-6 gap-y-1 border-b border-line px-1 py-3.5 sm:grid-cols-[11rem_1fr_auto]";
    row.dataset.finding = String(index);
    row.tabIndex = 0;

    const label = document.createElement("span");
    label.className = "font-medium";
    label.textContent = labelName(entity.label);

    const change = document.createElement("span");
    change.className =
      "col-span-2 row-start-2 min-w-0 font-mono text-[0.85rem] break-all text-muted sm:col-span-1 sm:row-start-auto";
    const value = document.createElement("span");
    value.className = "text-ink";
    value.textContent = entity.value ?? "";
    change.append(value);
    if (replacement === "") {
      change.append(" is removed");
    } else if (replacement !== undefined) {
      change.append(" becomes ");
      const mark = document.createElement("mark");
      mark.className = "redaction";
      mark.textContent = replacement;
      change.append(mark);
    }

    const confidence = document.createElement("span");
    confidence.className = "inline-flex items-center gap-2.5 text-sm text-muted tabular-nums";
    const dots = document.createElement("span");
    dots.className = "dots";
    dots.setAttribute("aria-hidden", "true");
    const filled = dotsFor(entity.confidence);
    for (let i = 0; i < 3; i++) {
      const dot = document.createElement("i");
      if (i < filled) dot.className = "on";
      dots.append(dot);
    }
    confidence.append(dots, entity.confidence.toFixed(2));
    confidence.title = "Confidence";

    row.append(label, change, confidence);
    findingsBody.append(row);
  }
  noFindings.hidden = findings.length > 0;
  findingsPanel.hidden = false;
}

/** Light up a finding and its redaction together while either is pointed at. */
export function linkFindings(): void {
  const { output, findingsBody } = elements;
  const light = (index: string | undefined, on: boolean) => {
    if (index === undefined) return;
    for (const node of document.querySelectorAll(`[data-finding="${index}"]`)) {
      node.classList.toggle("is-hot", on);
    }
  };
  for (const root of [output, findingsBody]) {
    for (const [enter, leave] of [
      ["pointerover", "pointerout"],
      ["focusin", "focusout"],
    ] as const) {
      root.addEventListener(enter, (event) =>
        light((event.target as HTMLElement).closest<HTMLElement>("[data-finding]")?.dataset.finding, true),
      );
      root.addEventListener(leave, (event) =>
        light((event.target as HTMLElement).closest<HTMLElement>("[data-finding]")?.dataset.finding, false),
      );
    }
  }
}
