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
/// `{k:"m"|"d"|"u"|"c",x,y}` pointer, `{k:"s",s}` scroll (`s=0` = window),
/// `{k:"i",s}` input/change, `{k:"f",s}` focus (`s=0` = blur), `{k:"sel",a,ao,f,fo}`
/// selection, `{k:"v"}` resize. `s`/`a`/`f` are handles for `__dcI.take(handle)`.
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
  addEventListener('pointerdown', (e) => send({ k: 'd', x: e.clientX, y: e.clientY }), o);
  addEventListener('pointerup', (e) => send({ k: 'u', x: e.clientX, y: e.clientY }), o);
  addEventListener('click', (e) => send({ k: 'c', x: e.clientX, y: e.clientY }), o);
  addEventListener('scroll', (e) => { scrolls.add(e.target); later(); }, o);
  const field = (e) => send({ k: 'i', s: keep(target(e)) });
  addEventListener('input', field, o);
  addEventListener('change', field, o);
  addEventListener('focusin', (e) => send({ k: 'f', s: keep(target(e)) }), o);
  addEventListener('focusout', (e) => { if (!e.relatedTarget) send({ k: 'f', s: 0 }); }, o);
  document.addEventListener('selectionchange', () => { sel = true; later(); }, o);
  addEventListener('resize', () => send({ k: 'v' }), o);
})();"#;

/// `callFunctionOn` body reading a sheet owner's live CSSOM (`this` = `<style>`/`<link>`).
pub(crate) const READ_OWNED_SHEET_FN: &str = "function(){try{const s=this.sheet;if(!s)return null;return {t:Array.from(s.cssRules,r=>r.cssText).join('\\n'),b:s.href||this.ownerDocument.baseURI}}catch(e){return null}}";

/// `callFunctionOn` body reading `adoptedStyleSheets[i]` of a document or shadow root.
pub(crate) const READ_ADOPTED_SHEET_FN: &str = "function(i){try{const s=this.adoptedStyleSheets[i];if(!s)return null;const d=this.ownerDocument||this;return {t:Array.from(s.cssRules,r=>r.cssText).join('\\n'),b:d.baseURI}}catch(e){return null}}";

/// `callFunctionOn` body reading a form control's live state.
pub(crate) const READ_FIELD_FN: &str = "function(){const t=(this.localName||'').toLowerCase();return {tag:t,type:(this.type||'').toLowerCase(),v:typeof this.value==='string'?this.value:null,c:typeof this.checked==='boolean'?this.checked:null,s:typeof this.selectedIndex==='number'?this.selectedIndex:null}}";

pub(crate) const READ_SCROLL_FN: &str = "function(){return [this.scrollLeft||0,this.scrollTop||0]}";

/// `callFunctionOn` body reading canvas pixels (fails for tainted canvases).
pub(crate) const READ_CANVAS_FN: &str = "function(){try{if(!this.width||!this.height)return null;return {d:this.toDataURL('image/webp',0.85),w:this.width,h:this.height}}catch(e){return null}}";
