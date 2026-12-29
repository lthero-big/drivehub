import assert from "node:assert/strict";
import { readFileSync } from "node:fs";
import { test } from "node:test";
import { OAUTH_ERRORS } from "../src/lib/oauthErrors.ts";

test("every server OAuth error code has a message, and none is stale", () => {
  const rs = readFileSync(new URL("../../server/crates/api/src/oauth_api.rs", import.meta.url), "utf8");
  const codes = [...new Set(rs.match(/"OAUTH_[A-Z_]+"/g)!.map((s) => s.slice(1, -1)))].sort();
  assert.ok(codes.length > 10);
  assert.deepEqual(Object.keys(OAUTH_ERRORS).sort(), codes);
});
