import { gzipSync } from "node:zlib"; import fs from "node:fs";
// Real-Chrome check (jsdom can't catch cross-realm CSSOM bugs): adopted sheets apply in the replay
// iframe (document and shadow roots), a captured modal <dialog open> replays as :modal, and css
// insert/delete events on <style> sheets apply and seek both ways.
// Run: pnpm build && node tests/chrome/cssom-realm.mjs  (CHROME=path, CHROME_NO_SANDBOX=1 inside sandboxes)
import { execFileSync } from "node:child_process"; import os from "node:os"; import path from "node:path";
const here=path.dirname(new URL(import.meta.url).pathname);
const P=path.join(here,"../../dist/player.min.js");
const tmp=fs.mkdtempSync(path.join(os.tmpdir(),"dc-realm-"));
// media.min.js ships next to the player: it applies the recorded top layer (the modal) in files.
fs.copyFileSync(path.join(path.dirname(P),"media.min.js"),path.join(tmp,"media.min.js"));
const tree=[0,"#doc",{},[[1,"#d","html"],[2,"html",{},[[3,"head",{},[]],[4,"body",{},[[6,"h1",{id:"t"},[[7,"#t","Hi"]]],[8,"button",{id:"b"},[[9,"#t","Go"]]],[10,"x-card",{id:"host"},[[11,"#s","open",[4],[[12,"span",{id:"in"},[[13,"#t","shadow"]]]]]]],[14,"dialog",{id:"dlg",open:""},[[15,"#t","modal"]]]]]]]]];
const frame={url:"https://e.test/",title:"T",vp:{w:800,h:400,dpr:1},scroll:[0,0],
 sheets:[{id:1,css:"h1{color:rgb(0,0,255)}"},{id:3,css:"h1{color:rgb(255,165,0)}",adopted:true},{id:4,css:"#in{color:rgb(128,0,128)}",adopted:true}],adoptedSheets:[3],topLayer:[{id:14,kind:"dialog-modal"}],tree};
const doc={v:1,meta:{createdAt:"2026-12-21T00:00:00Z",generator:"t",title:"t",url:"https://e.test/",viewport:{w:800,h:400,dpr:1},colorScheme:"light",durationMs:3000,pages:[{t:0,url:"https://e.test/",title:"T",epoch:0}]},assets:{},
 events:[[0,"kf",{epoch:0,frame}],[1000,"css",{epoch:0,op:"insert",sheetId:1,idx:0,rule:"button{color:rgb(0,128,0)}"}],[2000,"css",{epoch:0,op:"delete",sheetId:1,idx:0}]]};
const gz=gzipSync(Buffer.from(JSON.stringify(doc)));const out=Buffer.alloc(16+gz.length);
out.write("DCAST\x01\x00\x00","latin1");out.writeUInt32LE(gz.length,8);out.writeUInt32LE(4,12);gz.copy(out,16);
fs.writeFileSync(path.join(tmp,"page.html"),`<!doctype html><div id=m style="width:800px;height:400px"></div><script>${fs.readFileSync(P,"utf8").replace(/<\/script/g,"<\\/script")}</script><script>
(async()=>{const b=Uint8Array.from(atob("${out.toString("base64")}"),c=>c.charCodeAt(0));
const p=await window.domcast.createPlayer(document.getElementById("m"),{src:b});
// (A rebuild from a keyframe is a new document in a new iframe: the current one, each time.)
const F=()=>document.querySelector("#m iframe:last-of-type");const col=id=>F().contentWindow.getComputedStyle(F().contentDocument.getElementById(id)).color;
const r={};await p.seek(0);r.h1_t0=col("t");const sh=F().contentDocument.getElementById("host").shadowRoot;r.shadow_t0=sh?F().contentWindow.getComputedStyle(sh.getElementById("in")).color:"no shadow root";r.dialog_modal=String(F().contentDocument.getElementById("dlg").matches(":modal"));r.btn_t0=col("b");await p.seek(1500);r.btn_t1500=col("b");await p.seek(2500);r.btn_t2500=col("b");
await p.seek(1500);r.btn_back1500=col("b");document.title="RESULT "+JSON.stringify(r);})().catch(e=>document.title="ERR "+e);
</script>`);
const chrome=process.env.CHROME||"/Applications/Google Chrome.app/Contents/MacOS/Google Chrome";
const args=["--headless=new","--mute-audio","--disable-gpu","--no-first-run",`--user-data-dir=${tmp}/prof`,"--virtual-time-budget=5000","--dump-dom",`file://${tmp}/page.html`];
if(process.env.CHROME_NO_SANDBOX) args.unshift("--no-sandbox");
const html=execFileSync(chrome,args,{encoding:"utf8",stdio:["ignore","pipe","ignore"]});
const m=html.match(/<title>RESULT ([^<]*)/); if(!m){console.error("no result:",html.match(/<title>[^<]*/)?.[0]);process.exit(1);}
const r=JSON.parse(m[1].replace(/&quot;/g,'"'));
const want={h1_t0:"rgb(255, 165, 0)",shadow_t0:"rgb(128, 0, 128)",dialog_modal:"true",btn_t0:"rgb(0, 0, 0)",btn_t1500:"rgb(0, 128, 0)",btn_t2500:"rgb(0, 0, 0)",btn_back1500:"rgb(0, 128, 0)"};
let ok=true; for(const k in want){ if(r[k]!==want[k]){ok=false;console.error(`FAIL ${k}: got ${r[k]} want ${want[k]}`);} }
console.log(ok?"PASS cssom-realm":"FAIL cssom-realm"); process.exit(ok?0:1);
