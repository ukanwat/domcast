// Focus is state (tests/fixtures/focus.mjs): at each t, playback, a seek from the end, a forward
// seek and a cold seek in a new player show the same focused element: the last focus or blur at
// or before t in that document, never one left over from an earlier seek or document.
// tests/fixtures/focus-take.dcast (dashboard.stripe.com/register): the focus moves from Email to
// Full name at t=3118 in a ptr with no id or x/y, after the keyframe at 2369; from 3190 on every
// path shows Full name.
import fs from "node:fs";
import path from "node:path";
import { focusFile, focusWant } from "../fixtures/focus.mjs";
import { expect, run } from "./harness.mjs";

const ts = Object.keys(focusWant).map(Number);
const { result } = await run({
  file: focusFile(),
  body: `const fo=(d)=>[...d.querySelectorAll("[data-dc-s~=focus],[data-dc-s~=focus-visible]")].map((e)=>e.id+(e.matches("[data-dc-s~=focus-visible]")?"+fv":"")).join(" ");
const mk=async()=>{const div=document.createElement("div");div.style.cssText="width:800px;height:500px";document.body.appendChild(div);const q=await window.domcast.createPlayer(div,{src:b});return [q,()=>[...div.querySelectorAll("iframe")].pop()];};
r.play={};r.seek={};r.forward={};r.cold={};
await p.seek(0);
for(const t of ${JSON.stringify(ts)}){await p.playUntil(t);r.play[t]=fo(f.contentDocument);}
for(const t of ${JSON.stringify(ts)}){await p.seek(1500);await p.seek(t);r.seek[t]=fo(f.contentDocument);}
await p.seek(0);
for(const t of ${JSON.stringify(ts)}){await p.seek(t);r.forward[t]=fo(f.contentDocument);}
for(const t of ${JSON.stringify(ts)}){const [c,h]=await mk();await c.seek(t);r.cold[t]=fo(h().contentDocument);}`,
});
const want = Object.fromEntries(Object.entries(focusWant).map(([k, v]) => [k, v]));
expect("focus", result, { play: want, seek: want, forward: want, cold: want });

const take = fs.readFileSync(path.join(path.dirname(new URL(import.meta.url).pathname), "../fixtures/focus-take.dcast"));
const takeTs = [2112, 3000, 3200, 3760, 5151];
const tk = await run({
  file: take,
  size: [1280, 800],
  body: `const fo=(d)=>[...d.querySelectorAll("[data-dc-s~=focus],[data-dc-s~=focus-visible]")].map((e)=>e.id+(e.matches("[data-dc-s~=focus-visible]")?"+fv":"")).join(" ");
const mk=async()=>{const div=document.createElement("div");div.style.cssText="width:1280px;height:800px";document.body.appendChild(div);const q=await window.domcast.createPlayer(div,{src:b,fit:"none"});return [q,()=>[...div.querySelectorAll("iframe")].pop()];};
r.play={};r.cold={};
for(const t of ${JSON.stringify(takeTs)}){await p.playUntil(t);r.play[t]=fo(f.contentDocument);}
for(const t of ${JSON.stringify(takeTs)}){const [c,h]=await mk();await c.seek(t);r.cold[t]=fo(h().contentDocument);}`,
});
const takeWant = { 2112: "register-email-input+fv", 3000: "register-email-input+fv", 3200: "register-name-input+fv", 3760: "register-name-input+fv", 5151: "register-name-input+fv" };
expect("focus take", tk.result, { play: takeWant, cold: takeWant });
