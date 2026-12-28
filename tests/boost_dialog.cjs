// Run from the repository root with jsdom 29 and esbuild 0.28 on NODE_PATH.
// Uses an isolated DOM without wallet providers or network access.
const assert = require("node:assert/strict");
const test = require("node:test");
const { JSDOM } = require("jsdom");
const { buildSync } = require("esbuild");

test("Boost resets scroll, heading focus and copy feedback when reopened", async (t) => {
  const { window } = new JSDOM('<div id="root"></div>', { url: "http://localhost/token/abc" });
  t.after(() => window.close());
  global.window = window;
  for (const key of ["document", "location", "localStorage", "HTMLElement", "Element", "Event"]) global[key] = window[key];
  for (const key of ["addEventListener", "removeEventListener", "dispatchEvent"]) global[key] = window[key].bind(window);
  global.matchMedia = () => ({ matches: false });
  global.fetch = () => { throw Error("Unexpected network request"); };
  let copied;
  Object.defineProperty(navigator, "clipboard", { value: { writeText: async text => { copied = text; } } });
  const dialog = window.HTMLDialogElement.prototype;
  dialog.showModal = function () { this.open = true; };
  dialog.close = function () { this.open = false; };
  dialog.scrollTo = function (_, top) { this.scrollTop = top; };

  const bundle = buildSync({
    stdin: { resolveDir: process.cwd() + "/web", contents: `
      export { BoostDialog, BoostContext } from "./src/Boost";
      export { createRoot } from "react-dom/client";
      export { createElement } from "react";
      export { flushSync } from "react-dom";
    ` },
    bundle: true, platform: "node", jsx: "automatic", loader: { ".css": "empty" }, write: false,
  });
  const mod = { exports: {}, require };
  new Function("module", "exports", "require", bundle.outputFiles[0].text)(mod, mod.exports, require);
  const { createRoot, createElement: h, flushSync, BoostContext, BoostDialog } = mod.exports;
  const renderStep = async run => {
    flushSync(run);
    await new Promise(resolve => setTimeout(resolve, 30));
  };
  const root = createRoot(document.querySelector("#root"));
  const info = { packs: [{ boosts: 10, hours: 12, usd: 10 }], golden_from: 50, okb_usd: 85 };
  const d = { address: "0x" + "ab".repeat(20), symbol: "DEMO", liquidity_usd: 5000, first_liq_at: Date.now()/1000 - 7200 };
  const show = open => renderStep(() => root.render(h(BoostContext, { value: info }, h(BoostDialog, { d, open, page: {} }))));
  const q = selector => document.querySelector(selector);
  try {
    await show(1);
    const box = q("dialog");
    box.scrollTop = 290;
    await renderStep(() => q(".b-go").click());
    await new Promise(resolve => setTimeout(resolve, 350));
    assert.equal(box.scrollTop, 0);
    assert.equal(document.activeElement, q("h2"));
    const initial = q(".b-alt").textContent;
    await renderStep(() => q(".b-alt").click());
    assert.equal(copied, location.href);
    assert.notEqual(q(".b-alt").textContent, initial);
    box.scrollTop = 90;
    box.close();
    await show(2);
    assert.equal(box.scrollTop, 0);
    await renderStep(() => q(".b-go").click());
    assert.equal(q(".b-alt").textContent, initial);
  } finally {
    await renderStep(() => root.unmount());
  }
});
