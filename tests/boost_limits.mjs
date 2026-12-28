import assert from "node:assert/strict";
import test from "node:test";
import { boostLimits } from "../web/src/boostLimits.ts";

test("show both warnings for a token near the age cutoff with few wallets", () => {
  assert.deepEqual(boostLimits(2, 7964, 12), { few: 2, soon: 7964 });
  assert.deepEqual(boostLimits(0, 7964, 24), { few: 0, soon: 7964 });
});

test("independent wallet and duration thresholds", () => {
  assert.deepEqual(boostLimits(5, 43200, 12), { few: null, soon: null });
  assert.deepEqual(boostLimits(4, 43200, 12), { few: 4, soon: null });
  assert.deepEqual(boostLimits(null, 43200, 24), { few: null, soon: 43200 });
});
