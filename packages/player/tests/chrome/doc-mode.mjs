import { gzipSync } from "node:zlib"; import fs from "node:fs";
// Real-Chrome check (jsdom has no layout or document modes):
// - a frame recorded with a doctype replays in standards mode (CSS1Compat), so `height:100%`
//   under an auto-height parent stays auto; one without a doctype replays in quirks mode;
// - the recorded color scheme wins over the host's: in a DARK host page, a LIGHT recording
//   evaluates `prefers-color-scheme: dark` as false inside the replay frame (CSS kept intact).
//   The host's preference is set here (dark, then light), whatever this machine's is.
// Run: pnpm build && node tests/chrome/doc-mode.mjs  (CHROME=path, CHROME_NO_SANDBOX=1 inside sandboxes)
import { execFileSync } from "node:child_process"; import os from "node:os"; import path from "node:path";
const here=path.dirname(new URL(import.meta.url).pathname);
const P=path.join(here,"../../dist/player.min.js");
const tmp=fs.mkdtempSync(path.join(os.tmpdir(),"dc-mode-"));
const css="#t{color:rgb(0,0,255)} @media (prefers-color-scheme: dark){#t{color:rgb(255,0,0)}} #wrap{background:#eee} #full{height:100%} :not(:defined){opacity:0} :defined{outline-color:rgb(1,2,3)}";
const body=[4,"body",{},[[5,"style",{},[[50,"#t",css]]],[6,"div",{id:"wrap"},[[7,"div",{id:"full"},[[8,"p",{id:"t"},[[9,"#t","hello"]]]]]]],
 [10,"x-defined",{id:"xd"},[[14,"#s","closed",[7],[[15,"span",{id:"in"},[[16,"#t","shadow"]]]]],[11,"#t","was defined"]]],[12,"x-pending",{id:"xp","data-dc-undefined":""},[[13,"#t","was not defined"]]]]];
const html=[2,"html",{},[[3,"head",{},[]],body]];
const rec=(withDoctype)=>{
  const tree=[0,"#doc",{},withDoctype?[[1,"#d","html"],html]:[html]];
  const frame={url:"https://e.test/",title:"T",vp:{w:600,h:400,dpr:1},colorScheme:"light",scroll:[0,0],
   sheets:[{id:7,css:"span{color:rgb(0,128,0)}",adopted:true},{id:8,css:"#t{font-weight:700}",adopted:true}],tree};
  if (withDoctype) frame.adoptedSheets=[8]; // B omits it: its document adopts nothing
  const doc={v:1,meta:{createdAt:"2026-12-21T00:00:00Z",generator:"t",title:"t",url:"https://e.test/",viewport:{w:600,h:400,dpr:1},colorScheme:"light",durationMs:100,pages:[{t:0,url:"https://e.test/",title:"T",epoch:0}]},assets:{},events:[[0,"kf",{epoch:0,frame}]]};
  const gz=gzipSync(Buffer.from(JSON.stringify(doc)));const out=Buffer.alloc(16+gz.length);
  out.write("DCAST\x01\x00\x00","latin1");out.writeUInt32LE(gz.length,8);out.writeUInt32LE(4,12);gz.copy(out,16);
  return out.toString("base64");
};
fs.writeFileSync(path.join(tmp,"page.html"),`<!doctype html><meta name="color-scheme" content="dark"><style>:root{color-scheme:dark}</style>
<div id=a style="width:600px;height:400px"></div><div id=b style="width:600px;height:400px"></div>
<script>${fs.readFileSync(P,"utf8").replace(/<\/script/g,"<\\/script")}</script><script>
(async()=>{const bytes=s=>Uint8Array.from(atob(s),c=>c.charCodeAt(0));
const pa=await window.domcast.createPlayer(document.getElementById("a"),{src:bytes("${rec(true)}"),fit:"none"});
const pb=await window.domcast.createPlayer(document.getElementById("b"),{src:bytes("${rec(false)}"),fit:"none"});
await pa.seek(0);await pb.seek(0);
const fa=document.querySelector("#a iframe"),fb=document.querySelector("#b iframe");
const da=fa.contentDocument,db=fb.contentDocument,wa=fa.contentWindow,wb=fb.contentWindow;
const op=id=>wa.getComputedStyle(da.getElementById(id)).opacity;
const sr=da.getElementById("xd").shadowRoot;
const r={docBoldB:wb.getComputedStyle(db.getElementById("t")).fontWeight,shadowColor:sr?wa.getComputedStyle(sr.getElementById("in")).color:null,docBold:wa.getComputedStyle(da.getElementById("t")).fontWeight,
 definedOpacity:op("xd"),undefinedOpacity:op("xp"),divDefined:wa.getComputedStyle(da.getElementById("wrap")).outlineColor,
 hostDark:matchMedia("(prefers-color-scheme: dark)").matches,
 modeA:da.compatMode,modeB:db.compatMode,
 fullA:Math.round(da.getElementById("full").getBoundingClientRect().height),
 fullB:Math.round(db.getElementById("full").getBoundingClientRect().height),
 frameDark:wa.matchMedia("(prefers-color-scheme: dark)").matches,
 color:wa.getComputedStyle(da.getElementById("t")).color,
 cssKept:da.querySelector("style:not([data-dc-base])")?.textContent.includes("prefers-color-scheme: dark"),
 meta:da.querySelector("meta[name=color-scheme]")?.getAttribute("content")};
document.title="RESULT "+JSON.stringify(r);})().catch(e=>document.title="ERR "+e);
</script>`);
const chrome=process.env.CHROME||"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
let ok=true;
for (const [scheme,setting] of [["dark",0],["light",1]]) {
const args=["--headless=new",`--blink-settings=preferredColorScheme=${setting}`,"--mute-audio","--disable-gpu","--no-first-run",`--user-data-dir=${tmp}/prof-${scheme}`,"--virtual-time-budget=5000","--dump-dom",`file://${tmp}/page.html`];
if(process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
const out=execFileSync(chrome,args,{encoding:"utf8",stdio:["ignore","pipe","ignore"]});
const m=out.match(/<title>RESULT ([^<]*)/); if(!m){console.error("no result:",out.match(/<title>[^<]*/)?.[0]);process.exit(1);}
const r=JSON.parse(m[1].replace(/&quot;/g,'"'));
const checks={
  [`host page is ${scheme}`]:r.hostDark===(scheme==="dark"),
  "doctype frame is CSS1Compat":r.modeA==="CSS1Compat",
  "no-doctype frame is BackCompat":r.modeB==="BackCompat",
  "height:100% under auto parent stays auto in standards mode":r.fullA>0&&r.fullA<100,
  "height:100% resolves against the viewport in quirks mode":r.fullB>=380,
  "light recording is light inside a dark or light host":r.frameDark===false&&r.color==="rgb(0, 0, 255)",
  "prefers-color-scheme CSS kept intact":r.cssKept===true,
  "no color-scheme meta is forced into the replay (the iframe element carries it)":r.meta===undefined,
  "shadow root adopted sheet applies inside the shadow root":r.shadowColor==="rgb(0, 128, 0)",
  "document adopted sheet survives shadow adoption":r.docBold==="700",
  "no adoptedSheets = document adopts nothing (shadow sheets stay scoped)":r.docBoldB==="400",
  "custom element defined when recorded matches :defined":r.definedOpacity==="1",
  "custom element undefined when recorded matches :not(:defined)":r.undefinedOpacity==="0",
  "plain elements still match :defined":r.divDefined==="rgb(1, 2, 3)",
};
for(const [k,v] of Object.entries(checks)){ if(!v){ok=false;console.error(`FAIL ${k} (${scheme} host): ${JSON.stringify(r)}`);} }
}
console.log(ok?"PASS doc-mode":"FAIL doc-mode"); process.exit(ok?0:1);
