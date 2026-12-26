import { env } from "cloudflare:test";
import { describe, expect, it } from "vitest";

import * as base64url from "../src/base64url";
import { handleKey, open, seal } from "../src/handle";
import type { Target } from "../src/validate";

const target: Target = { apns_token: "ab".repeat(32), environment: "production" };

describe("push handles", () => {
  it("uses a fresh 96-bit nonce every time", async () => {
    const key = await handleKey(env.HANDLE_KEY);
    const [a, b] = [await seal(key, target), await seal(key, target)];
    expect(a).not.toEqual(b);
    const nonceA = base64url.decode(a)?.subarray(0, 12);
    const nonceB = base64url.decode(b)?.subarray(0, 12);
    expect(nonceA).toHaveLength(12);
    expect(nonceA).not.toEqual(nonceB);
  });

  it("rejects tampered handles", async () => {
    const key = await handleKey(env.HANDLE_KEY);
    const bytes = base64url.decode(await seal(key, target));
    if (!bytes) throw new Error("decode failed");
    for (const index of [0, 13, bytes.length - 1]) {
      const copy = bytes.slice();
      copy[index] = (copy[index] ?? 0) ^ 1;
      expect(await open(key, base64url.encode(copy))).toBeNull();
    }
    expect(await open(key, "not a handle")).toBeNull();
    expect(await open(key, base64url.encode(bytes.subarray(0, 20)))).toBeNull();
  });

  it("refuses a HANDLE_KEY that isn't 32 bytes", () => {
    expect(() => handleKey("c2hvcnQ")).toThrow(/32 bytes/);
  });
});
