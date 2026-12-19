// Invariant: playback and seek produce the same replay at any time t. For real recordings, one
// player plays (playUntil: the real playback path, events applied incrementally frame by frame)
// to sampled times; a second player seeks to each time from the end (a rebuild from the keyframe).
// At each t both must have the same DOM (tree, attributes, text, form values, every scroll offset)
// and the same layout (each element's offset box). Blob URLs are per player, so they compare as
// "blob:". DCAST_FILES=a.dcast,b.dcast adds recordings (e.g. fresh real-site ones).
import fs from "node:fs";
import path from "node:path";
import { focusFile } from "../fixtures/focus.mjs";
import { scrollTimelineFile } from "../fixtures/scroll-timeline.mjs";
import { expect, run } from "./harness.mjs";

const here = path.dirname(new URL(import.meta.url).pathname);
const rec = path.join(here, "../../../../site/public/rec");
// Every real recording the site ships (whatever the page currently shows); ONLY=1 with
// DCAST_FILES tests just those files.
const files = process.env.ONLY
  ? []
  : fs.readdirSync(rec).filter((n) => n.endsWith(".dcast")).sort().map((n) => path.join(rec, n));
if (process.env.DCAST_FILES) files.push(...process.env.DCAST_FILES.split(","));
const SAMPLES = Number(process.env.SAMPLES || 8);

const body = `
const snap = (d) => {
  const out = [];
  const walk = (n, dep) => {
    const pad = " ".repeat(dep);
    if (n.nodeType === 3 || n.nodeType === 8) { out.push(pad + n.nodeName + " " + JSON.stringify(n.nodeValue)); return; }
    if (n.nodeType === 9) {
      out.push(pad + "#doc scroll=" + n.defaultView.scrollX + "," + n.defaultView.scrollY);
      // Focus is state: the focused element (and whether it shows a ring), and the document's own.
      // Hover and the pressed element are state too: every element's data-dc-s is compared below.
      const fe = n.querySelector("[data-dc-s~=focus]"), ae = n.activeElement;
      out.push(pad + "#focus " + (fe ? fe.localName + "#" + fe.id + " fv=" + fe.matches("[data-dc-s~=focus-visible]") + " within=" + n.querySelectorAll("[data-dc-s~=focus-within]").length : "none") + " active=" + (ae ? ae.localName : "none"));
    }
    if (n.nodeType === 1) {
      const a = [...n.attributes].map((x) => x.name + "=" + JSON.stringify(x.value)).sort().join(" ");
      let s = pad + "<" + n.localName + " " + a + ">";
      if (/^(INPUT|TEXTAREA|SELECT)$/.test(n.tagName)) s += " .value=" + JSON.stringify(n.value) + " .checked=" + n.checked;
      if (n.scrollTop || n.scrollLeft) s += " .scroll=" + n.scrollLeft + "," + n.scrollTop;
      if ("offsetTop" in n) s += " .box=" + [n.offsetLeft, n.offsetTop, n.offsetWidth, n.offsetHeight];
      // Its animations at t, from the recording timeline (not from when this player saw them).
      // A scroll-driven one has no time (its progress is the scroll offset compared here, sampled
      // only when a frame renders): it compares by name.
      const an = n.getAnimations ? n.getAnimations().map((a) => (a.animationName || a.transitionProperty || "") + "@" + (a.timeline === n.ownerDocument.timeline ? Math.round(a.currentTime) : "scroll")) : [];
      if (an.length) s += " .anims=" + an.join(",");
      out.push(s);
      if (n.shadowRoot) for (const c of n.shadowRoot.childNodes) walk(c, dep + 2);
      if (n.localName === "iframe" && n.contentDocument) walk(n.contentDocument, dep + 2);
    }
    for (const c of n.childNodes) walk(c, dep + 1);
  };
  walk(d, 0);
  return out.map((l) => l.replace(/blob:[^"\\\\)]*/g, "blob:"));
};
const div = document.createElement("div");
div.style.cssText = "width:800px;height:500px";
document.body.appendChild(div);
const q = await window.domcast.createPlayer(div, { src: b });
// The current replay iframe (a rebuild from a keyframe is a new document in a new iframe).
const g = () => [...div.querySelectorAll("iframe")].pop();
const dur = p.meta().durationMs;
r.diffs = [];
for (let i = 1; i <= ${SAMPLES}; i++) {
  const t = Math.round((dur * i) / (${SAMPLES} + 1));
  await p.playUntil(t);
  await q.seek(dur);
  await q.seek(t);
  const a = snap(f.contentDocument), c = snap(g().contentDocument);
  let k = 0;
  while (k < a.length && a[k] === c[k]) k++;
  if (k < a.length || a.length !== c.length) r.diffs.push({ t, play: (a[k] || "").slice(0, 300), seek: (c[k] || "").slice(0, 300) });
}`;

// Plus recordings of what real ones may hold: a scroll-driven animation, focus changes.
// tests/fixtures/focus-invite.dcast: a real take whose focus moves in a ptr that names no node.
const synthetic = [["scroll-timeline", scrollTimelineFile()], ["focus", focusFile()], ["focus-invite.dcast", fs.readFileSync(path.join(here, "../fixtures/focus-invite.dcast"))],
  // REVIEW-V1 M4: hover across a keyframe and a recorded class write (compared via data-dc-s).
  ...["hoverkf.dcast", "hoverclass.dcast"].map((n) => [n, fs.readFileSync(path.join(here, "../fixtures", n))])];
for (const [name, file] of [...files.map((f) => [path.basename(f), fs.readFileSync(f)]), ...synthetic]) {
  const { result } = await run({ file, body });
  expect(`play-seek ${name}`, result, { diffs: [] });
}
