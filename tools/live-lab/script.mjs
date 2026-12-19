// The lab's scripted session: the same inputs, timings and regions in both modes. Each step
// returns the wall time of its decisive input (a press, the last move onto a target, the first
// key or wheel); its region is the union of the selectors' boxes before and after.
// `scope`: lab (this branch: clicks, hovers, delay) or another helper's (docswap, fonts, media).
export async function script(api, step) {
  const { hover, leave, click, moveTo, pageXY, type, wheel, back, ready, sleep } = api;
  const nav = (name, sel, readySel, scope = "docswap") =>
    step(name, { kind: "nav", region: [":viewport"], window: 3000, scope }, async () => {
      const t = await click(sel);
      await ready(readySel);
      return t;
    });
  const cssMenu = [".item.css", ".item.css .dropdown"];
  const jsMenu = [".item.js", ".item.js .dropdown"];
  await moveTo(pageXY(640, 470), 100);
  await sleep(300);

  await step("hover CSS menu", { kind: "hover", region: cssMenu }, () => hover("#m-products", 300));
  await step("hover CSS menu item", { kind: "hover", region: cssMenu }, () => hover("#p-beta", 200));
  await step("click CSS menu item", { kind: "click", region: [".item.css .dropdown", "#picked"] }, () => click(null));
  await step("leave CSS menu", { kind: "hover", region: cssMenu }, () => leave(640, 470, [".item.css .dropdown"]));
  await step("hover JS menu", { kind: "hover", region: jsMenu }, () => hover("#m-docs", 300));
  await step("hover JS menu item", { kind: "hover", region: jsMenu }, () => hover("#d-api", 200));
  await step("click JS menu item", { kind: "click", region: [".item.js .dropdown", "#picked"] }, () => click(null));
  await step("leave JS menu", { kind: "hover", region: jsMenu }, () => leave(640, 470, [".item.js .dropdown"]));
  // A 300 ms linear hover fade: Chrome animates it, so must the replica (compare at +150 ms).
  await step("hover fade button (300 ms transition)", { kind: "hover", region: ["#fadeBtn"] }, () => hover("#fadeBtn", 250));
  await step("leave fade button (300 ms transition)", { kind: "hover", region: ["#fadeBtn"] }, () => leave(640, 470, ["#fadeBtn"]));
  for (const i of [1, 2, 3]) await step(`click counter + #${i}`, { kind: "click", region: ["#count", "#inc"] }, () => click("#inc", i === 1 ? 250 : 60));
  await step("double click counter (2 clicks 180 ms)", { kind: "click", region: ["#count", "#inc"] }, async () => {
    const a = await click(null);
    await sleep(60);
    await click(null);
    return a;
  });
  await step("click toggle", { kind: "click", region: ["#toggle"] }, () => click("#toggle"));
  await step("click tab Details", { kind: "click", region: [".tabs", ".panel"] }, () => click("#tab1"));
  await step("click tab Settings", { kind: "click", region: [".tabs", ".panel"] }, () => click("#tab2"));
  await step("hover tiles sweep", { kind: "hover", region: [".tiles"] }, async () => {
    await hover("#tile0", 250);
    await sleep(150);
    return hover("#tile3", 500);
  });
  await step("hover tiles fast sweep back", { kind: "hover", region: [".tiles"] }, () => hover("#tile4", 200));
  // A click that slides a panel in (the page toggles a class; Chrome runs its 250 ms transition).
  await step("click slide-in panel open (250 ms transition)", { kind: "click", region: ["#drawer"] }, () => click("#slideBtn", 250));
  await step("click slide-in panel closed (250 ms transition)", { kind: "click", region: ["#drawer"] }, () => click("#slideBtn", 120));
  await step("open modal", { kind: "click", region: [".modal", "#openModal"] }, () => click("#openModal"));
  await step("close modal", { kind: "click", region: [".modal", "#openModal"] }, () => click("#closeModal"));
  await step("add row", { kind: "click", region: ["#rows", "#addRow"] }, () => click("#addRow"));

  // Real-site patterns (the page ticks: the engine reads continuously, as on real sites).
  await step("hover slow-transition button", { kind: "hover", region: ["#slowBtn"] }, () => hover("#slowBtn", 250));
  await step("leave slow-transition button", { kind: "hover", region: ["#slowBtn"] }, () => leave(640, 470, ["#slowBtn"]));
  await step("hover card", { kind: "hover", region: ["#card2"] }, () => hover("#card2", 250, 0.6, 0.7));
  await step("click card body (stretched link)", { kind: "click", region: ["#card2", "#cardN"] }, () => click(null));
  await step("leave card", { kind: "hover", region: ["#card2"] }, () => leave(640, 300, ["#card2"]));
  await step("click overflowing text", { kind: "click", region: ["#ovf", "#ovfN"] }, async () => {
    await moveTo(await api.at("#ovf", 0.3, 1.5), 250);
    return click(null);
  });
  await step("click inline link in a paragraph", { kind: "click", region: ["#inlP"] }, () => click("#inlLink", 250));
  await step("click inline span in a paragraph", { kind: "click", region: ["#inlP"] }, () => click("#inlSpan", 250));
  await step("click grown button near its edge", { kind: "click", region: ["#growBtn", "#growN"] }, async () => {
    await hover("#growBtn", 250, 0.96, 0.5);
    await sleep(300);
    return click(null);
  });
  // Inside a same-origin frame (the page keeps ticking: frames keep arriving under a still pointer).
  const inFrame = async (sel, fx = 0.5, fy = 0.5) => { const f = await api.at("#frame", 0, 0); const r = await api.frameRect(sel); return { x: f.x + 1 + (r.l + r.w * fx), y: f.y + 1 + (r.t + r.h * fy) }; };
  await step("hover button in frame", { kind: "hover", region: ["#frame"], window: 2000 }, async () => moveTo(await inFrame("#fb2"), 300));
  await step("hover still in frame (frames arrive)", { kind: "hover", region: ["#frame"], window: 2000 }, async () => { await sleep(10); return Date.now(); });
  await step("click button in frame", { kind: "click", region: ["#frame"] }, () => click(null));
  await step("hover tiles slow sweep", { kind: "hover", region: [".tiles"] }, async () => {
    await hover("#tile8", 200);
    return hover("#tile11", 900);
  });

  await nav("link to SPA page", "#nav-spa", ".spa-view");
  await step("SPA route One", { kind: "click", region: [".spa-view"] }, () => click("#r-one"));
  await step("SPA route Two", { kind: "click", region: [".spa-view"] }, () => click("#r-two"));
  await step("history back (popstate)", { kind: "nav", region: [".spa-view"], scope: "lab" }, () => back());

  await nav("link to form page", "#nav-form", "#name");
  await step("click text input", { kind: "click", region: ["#name"] }, () => click("#name"));
  await step("type 'hello lab'", { kind: "type", region: ["#name"], window: 2000 }, () => type("hello lab"));
  await step("click checkbox", { kind: "click", region: ["label:has(#agree)"] }, () => click("#agree"));
  await step("click radio", { kind: "click", region: ["label:has(#r1)"] }, () => click("#r1"));

  await nav("link to list page", "#nav-list", "#li0");
  await step("hover list row", { kind: "hover", region: ["#li3"] }, () => hover("#li3", 250));
  await step("wheel fling down", { kind: "scroll", region: [":viewport"], window: 2000, scope: "scroll" }, async () => {
    await moveTo(pageXY(640, 500), 150);
    return wheel(2400);
  });

  await nav("link to media page", "#nav-media", "#cv", "media");
  await nav("link to system-font page", "#nav-sys", ".sys #inc", "fonts");
  await step("click + on system-font page", { kind: "click", region: ["#count", "#inc"], scope: "fonts" }, () => click("#inc"));
  await nav("link to home", "#nav-home", "#tile0");
  await step("hover tile after navigation", { kind: "hover", region: [".tiles"] }, () => hover("#tile5", 300));
}
