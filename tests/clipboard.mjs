import assert from "node:assert/strict";
import test from "node:test";
import { copyText } from "../web/src/clipboard.ts";

test("clipboard denied with no fallback returns a manual copy result", async (t) => {
  const original = Object.getOwnPropertyDescriptor(globalThis, "navigator");
  Object.defineProperty(globalThis, "navigator", { configurable: true, value: { clipboard: {
    async writeText() { throw Error("denied"); },
  } } });
  globalThis.document = {};
  t.after(() => {
    delete globalThis.document;
    if (original) Object.defineProperty(globalThis, "navigator", original);
    else delete globalThis.navigator;
  });
  assert.equal(await copyText("0xabc"), false);
  for (const mode of ["success", "failure", "throw"]) {
    const events = [];
    document.activeElement = { focus: () => events.push("focus") };
    // Inside the open dialog, wherever the focus is.
    document.querySelector = q => q === "dialog[open]" ? { append: f => events.push(f.value) } : null;
    document.createElement = () => ({ style: {}, select: () => events.push("select"), remove: () => events.push("remove") });
    document.execCommand = action => {
      events.push(action);
      if (mode === "throw") throw Error("blocked");
      return mode === "success";
    };
    assert.equal(await copyText("0xabc"), mode === "success");
    assert.deepEqual(events, ["0xabc", "select", "copy", "remove", "focus"]);
  }
});
