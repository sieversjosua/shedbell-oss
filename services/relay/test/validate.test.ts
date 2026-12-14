import { describe, expect, it } from "vitest";

import { ipKey } from "../src/ratelimit";
import { parsePush, parseTarget, tail } from "../src/validate";

const token = "0123456789abcdef".repeat(4);

describe("parseTarget", () => {
  it("accepts hex tokens and normalizes case", () => {
    expect(parseTarget({ apns_token: token.toUpperCase(), environment: "development" })).toEqual({
      ok: true,
      value: { apns_token: token, environment: "development" },
    });
  });

  it.each([
    [null],
    [[]],
    ["text"],
    [{ environment: "production" }],
    [{ apns_token: "xyz", environment: "production" }],
    [{ apns_token: token.slice(0, 32), environment: "production" }],
    [{ apns_token: token, environment: "staging" }],
    [{ apns_token: 42, environment: "production" }],
  ])("rejects %j", (body) => {
    expect(parseTarget(body).ok).toBe(false);
  });
});

describe("parsePush", () => {
  const handle = "A".repeat(60);

  it("accepts a valid request id", () => {
    expect(parsePush({ push_handle: handle, request_id: "r_19a2b3c4d5e01" }).ok).toBe(true);
  });

  it.each(["", "r_", "x_abc", "r_ABC", "r_abc-def", `r_${"a".repeat(33)}`, "r_abc\n"])(
    "rejects request_id %j",
    (id) => {
      expect(parsePush({ push_handle: handle, request_id: id }).ok).toBe(false);
    },
  );

  it("rejects malformed handles", () => {
    expect(parsePush({ push_handle: "short", request_id: "r_a" }).ok).toBe(false);
    expect(parsePush({ push_handle: `${handle}+/=`, request_id: "r_a" }).ok).toBe(false);
  });
});

describe("helpers", () => {
  it("only shows the tail of secrets", () => {
    expect(tail(token)).toBe("…abcdef");
  });

  it("groups IPv6 clients by /64", () => {
    expect(ipKey("203.0.113.7")).toBe("203.0.113.7");
    expect(ipKey("2001:db8:1:2:aaaa::1")).toBe("2001:db8:1:2::/64");
    expect(ipKey("2001:db8:1:2:bbbb:cccc:dddd:eeee")).toBe("2001:db8:1:2::/64");
    expect(ipKey("2001:db8::1")).toBe("2001:db8:0:0::/64");
    expect(ipKey("::1")).toBe("0:0:0:0::/64");
  });
});
