//! The only script domcast puts into a page: an interaction reporter living in an isolated
//! world. It never reads or serializes DOM/CSS; it reports *that* something happened (and
//! where the pointer was), keeping the event target in a short-lived handle table the engine
//! resolves through `DOM.requestNode`.

/// Isolated world name (`Page.addScriptToEvaluateOnNewDocument.worldName`).
pub const ISOLATED_WORLD: &str = "domcast";
/// `Runtime.addBinding` name, scoped to [`ISOLATED_WORLD`] (invisible to page scripts).
pub const INTERACTION_BINDING: &str = "__dcIx";
/// Object group for remote objects the engine creates.
pub const OBJECT_GROUP: &str = "domcast";

/// Payloads (JSON via the binding):
/// `{k:"m",x,y}` pointer move, `{k:"d"|"u"|"c",x,y,s,kb}` down / up / click with the event's
/// own target (`s`; coordinates only locate pointer clicks) and `kb:1` for clicks with no
/// pointer (keyboard activation, `element.click()`), `{k:"s",s}` scroll (`s=0` = window),
/// `{k:"i",s}` input/change, `{k:"f",s}` focus (`s=0` = blur), `{k:"sel",a,ao,f,fo}`
/// selection, `{k:"v"}` resize, `{k:"md",s,r}` a media element's play/pause/seeked/
/// ratechange/volumechange/ended (`r` = event type). `s`/`a`/`f` are handles for `__dcI.take(handle)`.
pub const INTERACTION_JS: &str = r#"(() => {
  if (globalThis.__dcI) return;
  const emit = globalThis.__dcIx;
  if (typeof emit !== 'function') return;
  const refs = new Map();
  let seq = 0;
  const keep = (n) => {
    if (!n) return 0;
    const s = ++seq;
    refs.set(s, n);
    if (refs.size > 512) refs.delete(refs.keys().next().value);
    return s;
  };
  globalThis.__dcI = { take(s) { const n = refs.get(s); refs.delete(s); return n || null; } };
  const send = (o) => { try { emit(JSON.stringify(o)); } catch (_) {} };
  const target = (e) => { const p = e.composedPath ? e.composedPath() : null; return (p && p[0]) || e.target; };
  let move = null, sel = false, raf = 0;
  const scrolls = new Set();
  const flush = () => {
    raf = 0;
    if (move) { send(move); move = null; }
    for (const t of scrolls) {
      const win = t === document || t === document.documentElement || t === document.scrollingElement;
      send({ k: 's', s: win ? 0 : keep(t) });
    }
    scrolls.clear();
    if (sel) {
      sel = false;
      const s = getSelection();
      if (s && s.anchorNode && s.focusNode) {
        send({ k: 'sel', a: keep(s.anchorNode), ao: s.anchorOffset, f: keep(s.focusNode), fo: s.focusOffset });
      }
    }
  };
  const later = () => { if (!raf) raf = requestAnimationFrame(flush); };
  const o = { capture: true, passive: true };
  addEventListener('pointermove', (e) => { move = { k: 'm', x: e.clientX, y: e.clientY }; later(); }, o);
  const press = (k) => (e) => send({ k, x: e.clientX, y: e.clientY, s: keep(target(e)), kb: e.detail === 0 && !e.pointerType ? 1 : 0 });
  addEventListener('pointerdown', press('d'), o);
  addEventListener('pointerup', press('u'), o);
  addEventListener('click', press('c'), o);
  addEventListener('scroll', (e) => { scrolls.add(e.target); later(); }, o);
  const field = (e) => send({ k: 'i', s: keep(target(e)) });
  addEventListener('input', field, o);
  addEventListener('change', field, o);
  addEventListener('focusin', (e) => send({ k: 'f', s: keep(target(e)) }), o);
  addEventListener('focusout', (e) => { if (!e.relatedTarget) send({ k: 'f', s: 0 }); }, o);
  document.addEventListener('selectionchange', () => { sel = true; later(); }, o);
  addEventListener('resize', () => send({ k: 'v' }), o);
  const media = (e) => { const t = e.target; if (t && (t.localName === 'video' || t.localName === 'audio')) send({ k: 'md', s: keep(t), r: e.type }); };
  for (const ty of ['play', 'pause', 'seeked', 'ratechange', 'volumechange', 'ended']) addEventListener(ty, media, o);
})();"#;

/// CSSOM serializer (JS) used only for sheets mutated through the CSSOM. Chrome's `cssText`
/// loses `var()` shorthands that are followed by a longhand override in the same rule
/// (`background: var(--x); background-size: 4px` serializes `background-image: ;`), so
/// declaration blocks with empty values are rebuilt from `getPropertyValue(shorthand)` where
/// the browser can still provide it.
macro_rules! ser_js {
    () => {
        "const SH=['background','background-position','border','border-top','border-right','border-bottom','border-left','border-width','border-style','border-color','border-radius','border-image','border-block','border-inline','border-block-start','border-block-end','border-inline-start','border-inline-end','margin','margin-block','margin-inline','padding','padding-block','padding-inline','inset','inset-block','inset-inline','font','font-variant','flex','flex-flow','grid','grid-area','grid-template','grid-row','grid-column','gap','outline','overflow','transition','animation','list-style','text-decoration','text-emphasis','place-items','place-content','place-self','columns','column-rule','mask','scroll-margin','scroll-padding','container','offset','overscroll-behavior','contain-intrinsic-size','white-space'];\
         const imp=(st,p)=>st.getPropertyPriority(p)?' !important':'';\
         const decls=st=>{const t=st.cssText;if(!/:\\s*;/.test(t))return t;const out=[];for(const sh of SH){const v=st.getPropertyValue(sh);if(v&&v.includes('var('))out.push(sh+': '+v+imp(st,sh)+';');}for(let i=0;i<st.length;i++){const p=st[i];const v=st.getPropertyValue(p);if(v!=='')out.push(p+': '+v+imp(st,p)+';');}return out.join(' ');};\
         const ser=rules=>Array.from(rules,r=>{if(r.selectorText!==undefined&&r.style){const inner=r.cssRules&&r.cssRules.length?' '+ser(r.cssRules):'';return r.selectorText+' { '+decls(r.style)+inner+' }';}if(r.cssRules&&!r.style){const t=r.cssText;return t.slice(0,t.indexOf('{'))+'{\\n'+ser(r.cssRules)+'\\n}';}return r.cssText;}).join('\\n');\
         const sheetOf=(n,i)=>typeof i==='number'?(n.adoptedStyleSheets||[])[i]:n.sheet;\
         const baseOf=(n,s)=>s.href||(n.ownerDocument||n).baseURI;"
    };
}

/// `callFunctionOn` body: CSSOM text of `this.sheet` (owner element) or
/// `this.adoptedStyleSheets[i]` (document / shadow root). Returns `{t, b}` (text, base URL).
pub(crate) const READ_SHEET_FN: &str = concat!(
    "function(i){try{",
    ser_js!(),
    "const s=sheetOf(this,i);if(!s)return null;return {t:ser(s.cssRules),b:baseOf(this,s)};}catch(e){return null}}"
);

/// `callFunctionOn` body: checks the sheet's source text `src` against its live CSSOM by
/// top-level rule count (source re-parsed in the isolated world). `{ok:true}` = the source is
/// exact; otherwise the CSSOM was changed before we saw it and `{ok:false, t, b}` carries the
/// CSSOM text. Cross-origin sheets (unreadable `cssRules`) cannot be scripted, so their source
/// is exact.
pub(crate) const VERIFY_SHEET_FN: &str = concat!(
    "function(src,i){try{",
    ser_js!(),
    "const s=sheetOf(this,i);if(!s)return {ok:true};let rules;try{rules=s.cssRules}catch(e){return {ok:true}}\
     let imports=0;for(const r of rules){if(r.styleSheet!==undefined&&r.href!==undefined)imports++;}\
     const c=new CSSStyleSheet();try{c.replaceSync(src)}catch(e){}\
     if(c.cssRules.length===rules.length-imports)return {ok:true};\
     return {ok:false,t:ser(rules),b:baseOf(this,s)};}catch(e){return {ok:true}}}"
);

/// `callFunctionOn` body reading one node's live values with the isolated world's native
/// getters: `{v}` value, `{c}` checked, `{s}` selectedIndex, `{src}` currentSrc, `{x, y}`
/// scroll offsets. The per-node counterpart of `DOMSnapshot`'s value arrays, for subtree reads.
pub(crate) const READ_VALUE_FN: &str = "function(){const o={x:this.scrollLeft||0,y:this.scrollTop||0};const t=this.localName;\
 if(t==='input'){const ty=(this.type||'').toLowerCase();if(ty==='checkbox'||ty==='radio')o.c=!!this.checked;else o.v=String(this.value)}\
 else if(t==='textarea')o.v=String(this.value);else if(t==='select')o.s=this.selectedIndex;\
 else if(t==='img'||t==='video'||t==='audio')o.src=this.currentSrc||'';return o}";

/// `callFunctionOn` body reading a media element's playback state `{ct, p, r, vol, muted, src}` with
/// the isolated world's native getters. While paused, `ct` is the presented frame's media time
/// (`requestVideoFrameCallback`, tracked in this world from the first read on): just after
/// `pause()` the shown frame can be one frame ahead of `currentTime`. It is used only within a
/// frame of `currentTime` (a seek's new frame may not be presented yet).
pub(crate) const READ_MEDIA_FN: &str = "function(){if(!this.__dcRvfc&&this.requestVideoFrameCallback){this.__dcRvfc=1;\
const f=(n,m)=>{this.__dcShown=m.mediaTime;this.requestVideoFrameCallback(f)};this.requestVideoFrameCallback(f)}\
let ct=this.currentTime;if(this.paused&&typeof this.__dcShown==='number'&&Math.abs(this.__dcShown-ct)<0.1)ct=this.__dcShown;\
return {ct:ct,p:this.paused,r:this.playbackRate,vol:this.volume,muted:this.muted,src:this.currentSrc||''}}";

/// `callFunctionOn` body reading canvas pixels (fails for tainted canvases).
/// In the isolated world: a CSS transition of `this` on property `name`, as the engine computed
/// it: the property's Web Animations name, the from and to values, and the timing function.
/// In the isolated world: the computed box styles of a `<video>` (`FrameSnapshot::vstyle`).
pub(crate) const READ_VIDEO_STYLE_FN: &str = "function(){try{const c=getComputedStyle(this);return 'display position top right bottom left float z-index box-sizing width height min-width min-height max-width max-height margin-top margin-right margin-bottom margin-left padding-top padding-right padding-bottom padding-left border-top-width border-right-width border-bottom-width border-left-width border-top-style border-right-style border-bottom-style border-left-style border-top-color border-right-color border-bottom-color border-left-color border-top-left-radius border-top-right-radius border-bottom-right-radius border-bottom-left-radius object-fit object-position transform transform-origin opacity visibility vertical-align aspect-ratio filter box-shadow clip-path background-color outline-style outline-width outline-color'.split(' ').map(p=>p+':'+c.getPropertyValue(p)).join(';')}catch(e){return null}}";
pub(crate) const READ_TRANSITION_FN: &str = "function(name){try{const a=this.getAnimations().filter(x=>x.transitionProperty===name).pop();if(!a)return null;const k=a.effect.getKeyframes(),f=k[0],l=k[k.length-1];const p=Object.keys(f).find(x=>!['offset','easing','composite','computedOffset'].includes(x));return p?{p,from:String(f[p]),to:String(l[p]),e:f.easing!=='linear'?f.easing:a.effect.getTiming().easing}:null}catch(e){return null}}";
pub(crate) const READ_CANVAS_FN: &str = "function(){try{if(!this.width||!this.height)return null;return {d:this.toDataURL('image/webp',0.85),w:this.width,h:this.height}}catch(e){return null}}";
