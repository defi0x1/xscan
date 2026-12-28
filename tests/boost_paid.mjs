import assert from "node:assert/strict";
import test from "node:test";
import { outcome } from "../web/src/boostPaid.ts";
const T = "0xaa", U = "0xbb";

test("a boost by somebody else does not make a pending payment live", () => {
  assert.equal(outcome([], T, 260), null);
  assert.equal(outcome(null, T, 260), null);
  assert.equal(outcome([{ token: U, boosts: 50, active: true }], T, 260), null);
});
test("live even when an older boost ends at the same moment", () => {
  assert.deepEqual(outcome([{ token: T, boosts: 10, active: true }], T, 10), { at: "live", boosts: 10 });
});
test("counted, but the token does not show boosts", () => {
  assert.deepEqual(outcome([{ token: T, boosts: 50, active: true }], T, 0), { at: "hidden", boosts: 50 });
  assert.equal(outcome([{ token: T, boosts: 50, active: true }], T, null), null);
});
test("ended, while somebody else still boosts the token", () => {
  assert.deepEqual(outcome([{ token: T, boosts: 10, active: false }], T, 50), { at: "hidden", boosts: 10 });
});
test("a transaction with mixed expiry times only reports the active amount as live", () => {
  const paid = [{ token: T, boosts: 10, active: false }, { token: T, boosts: 50, active: true }];
  assert.deepEqual(outcome(paid, T, 50), { at: "live", boosts: 50 });
  assert.deepEqual(outcome(paid, T, 0), { at: "hidden", boosts: 60 });
});
