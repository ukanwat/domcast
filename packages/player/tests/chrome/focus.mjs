// Focus is state (tests/fixtures/focus.mjs): at each t, playback, a seek from the end, a forward
// seek and a cold seek in a new player show the same focused element: the last focus or blur at
// or before t in that document, never one left over from an earlier seek or document.
// tests/fixtures/focus-invite.dcast (our demo app's /invite/ page, recorded with the "focus" scene
// of site/recordings/drive.cjs): the focus moves from Email to Full name at t=6156 in a ptr that
// names no node, after the keyframe at 5000; from there on every path shows Full name.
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

const take = fs.readFileSync(path.join(path.dirname(new URL(import.meta.url).pathname), "../fixtures/focus-invite.dcast"));
const takeTs = [2000, 4900, 5200, 6140, 6170, 6500, 7951];
const tk = await run({
  file: take,
  size: [1280, 800],
  body: `const fo=(d)=>[...d.querySelectorAll("[data-dc-s~=focus],[data-dc-s~=focus-visible]")].map((e)=>e.id+(e.matches("[data-dc-s~=focus-visible]")?"+fv":"")).join(" ");
const mk=async()=>{const div=document.createElement("div");div.style.cssText="width:1280px;height:800px";document.body.appendChild(div);const q=await window.domcast.createPlayer(div,{src:b,fit:"none"});return [q,()=>[...div.querySelectorAll("iframe")].pop()];};
r.play={};r.cold={};
for(const t of ${JSON.stringify(takeTs)}){await p.playUntil(t);r.play[t]=fo(f.contentDocument);}
for(const t of ${JSON.stringify(takeTs)}){const [c,h]=await mk();await c.seek(t);r.cold[t]=fo(h().contentDocument);}`,
});
const [email, name] = ["invite-email+fv", "invite-name+fv"];
const takeWant = { 2000: email, 4900: email, 5200: email, 6140: email, 6170: name, 6500: name, 7951: name };
expect("focus take", tk.result, { play: takeWant, cold: takeWant });
