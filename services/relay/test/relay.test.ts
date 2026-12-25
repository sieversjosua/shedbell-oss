import { env } from "cloudflare:test";
import { exports } from "cloudflare:workers";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import * as base64url from "../src/base64url";
import { resetProviderToken } from "../src/apns";
import { PUSHES_PER_IP, PUSHES_PER_PHONE } from "../src/ratelimit";

let ipCounter = 0;
/** Every test gets its own client IP so rate-limit state never leaks between tests. */
function freshIp(): string {
  ipCounter += 1;
  return `198.51.${Math.floor(ipCounter / 250)}.${ipCounter % 250}`;
}

function randomToken(): string {
  return Array.from(crypto.getRandomValues(new Uint8Array(32)), (b) => b.toString(16).padStart(2, "0")).join("");
}

function post(path: string, body: unknown, ip: string): Promise<Response> {
  return exports.default.fetch(
    new Request(`https://push.shedbell.com${path}`, {
      method: "POST",
      headers: { "content-type": "application/json", "cf-connecting-ip": ip },
      body: typeof body === "string" ? body : JSON.stringify(body),
    }),
  );
}

async function createHandle(
  ip: string,
  token = randomToken(),
  environment: "development" | "production" = "production",
): Promise<string> {
  const response = await post("/v1/handles", { apns_token: token, environment }, ip);
  expect(response.status).toBe(200);
  const body: unknown = await response.json();
  if (typeof body !== "object" || body === null || !("push_handle" in body) || typeof body.push_handle !== "string") {
    throw new Error("no push_handle");
  }
  return body.push_handle;
}

interface ApnsCall {
  url: string;
  headers: Headers;
  body: string;
}

/** Replaces outbound fetch (APNs) with `respond`, recording every call. */
function mockApns(respond: (call: ApnsCall, index: number) => Response): ApnsCall[] {
  const calls: ApnsCall[] = [];
  vi.spyOn(globalThis, "fetch").mockImplementation(async (input: RequestInfo | URL, init?: RequestInit) => {
    const request = new Request(input, init);
    const call = { url: request.url, headers: request.headers, body: await request.text() };
    calls.push(call);
    return respond(call, calls.length - 1);
  });
  return calls;
}

function apnsError(status: number, reason: string): Response {
  return new Response(JSON.stringify({ reason }), { status, headers: { "content-type": "application/json" } });
}

beforeEach(() => resetProviderToken());
afterEach(() => vi.restoreAllMocks());

describe("POST /v1/handles", () => {
  it("issues a handle that hides the token", async () => {
    const token = randomToken();
    const handle = await createHandle(freshIp(), token);
    expect(handle).not.toContain(token);
    expect(base64url.decode(handle)?.length).toBeGreaterThan(12 + 16);
  });

  it.each([
    ["not json", 400],
    [{ apns_token: "zz", environment: "production" }, 400],
    [{ apns_token: randomToken(), environment: "sandbox" }, 400],
  ])("rejects %j", async (body, status) => {
    expect((await post("/v1/handles", body, freshIp())).status).toBe(status);
  });

  it("rejects oversized bodies and other methods and paths", async () => {
    expect((await post("/v1/handles", "x".repeat(5000), freshIp())).status).toBe(400);
    const get = await exports.default.fetch(new Request("https://push.shedbell.com/v1/push"));
    expect(get.status).toBe(405);
    expect((await post("/v1/other", {}, freshIp())).status).toBe(404);
  });
});

describe("POST /v1/take-back", () => {
  it("sends a silent background push naming the closed requests", async () => {
    const ip = freshIp();
    const handle = await createHandle(ip);
    const calls = mockApns(() => new Response(null, { status: 200 }));
    const response = await post("/v1/take-back", { push_handle: handle, request_ids: ["r_a", "r_b"] }, ip);
    expect(response.status).toBe(204);
    expect(calls[0]?.headers.get("apns-push-type")).toBe("background");
    expect(calls[0]?.headers.get("apns-priority")).toBe("5");
    expect(JSON.parse(calls[0]?.body ?? "")).toEqual({
      aps: { "content-available": 1 },
      closed_request_ids: ["r_a", "r_b"],
    });
  });

  it("leaves the budget for calls alone", async () => {
    const ip = freshIp();
    const handle = await createHandle(ip);
    mockApns(() => new Response(null, { status: 200 }));
    for (let i = 0; i < PUSHES_PER_PHONE; i++) {
      await post("/v1/take-back", { push_handle: handle, request_ids: ["r_a"] }, ip);
    }
    expect((await post("/v1/take-back", { push_handle: handle, request_ids: ["r_a"] }, ip)).status).toBe(429);
    expect((await post("/v1/push", { push_handle: handle, request_id: "r_b" }, ip)).status).toBe(204);
  });

  it.each([[[]], [["../etc"]], ["r_a"], [Array<string>(21).fill("r_a")]])("rejects request_ids %j", async (ids) => {
    const calls = mockApns(() => new Response(null, { status: 200 }));
    expect((await post("/v1/take-back", { push_handle: "A".repeat(80), request_ids: ids }, freshIp())).status).toBe(400);
    expect(calls).toHaveLength(0);
  });
});

describe("POST /v1/push", () => {
  it("sends the fixed payload to APNs with a valid ES256 provider token", async () => {
    const ip = freshIp();
    const token = randomToken();
    const handle = await createHandle(ip, token, "development");
    const calls = mockApns(() => new Response(null, { status: 200 }));

    const response = await post("/v1/push", { push_handle: handle, request_id: "r_19a2b3c4d5e01" }, ip);
    expect(response.status).toBe(204);
    expect(calls).toHaveLength(1);
    const [call] = calls;
    if (!call) throw new Error("no APNs call");
    expect(call.url).toBe(`https://api.sandbox.push.apple.com/3/device/${token}`);
    expect(call.headers.get("apns-topic")).toBe("com.shedbell.app");
    expect(call.headers.get("apns-push-type")).toBe("alert");
    expect(call.headers.get("apns-priority")).toBe("10");
    const expiration = Number(call.headers.get("apns-expiration"));
    expect(expiration - Date.now() / 1000).toBeGreaterThan(590);
    expect(expiration - Date.now() / 1000).toBeLessThanOrEqual(600);
    expect(JSON.parse(call.body)).toEqual({
      aps: {
        alert: { title: "Shedbell", body: "An agent needs you" },
        sound: "default",
        "interruption-level": "time-sensitive",
        "thread-id": "shedbell",
      },
      request_id: "r_19a2b3c4d5e01",
    });

    // The JWT verifies against the public half of the test key.
    const jwt = call.headers.get("authorization")?.replace(/^bearer /, "") ?? "";
    const [header = "", claims = "", signature = ""] = jwt.split(".");
    const decodeJson = (part: string): unknown => JSON.parse(new TextDecoder().decode(base64url.decode(part) ?? new Uint8Array()));
    expect(decodeJson(header)).toEqual({ alg: "ES256", kid: "TESTKEY123" });
    expect(decodeJson(claims)).toMatchObject({ iss: "TESTTEAM12" });
    const publicKey = await crypto.subtle.importKey(
      "jwk",
      JSON.parse(env.TEST_APNS_PUBLIC_JWK),
      { name: "ECDSA", namedCurve: "P-256" },
      false,
      ["verify"],
    );
    const valid = await crypto.subtle.verify(
      { name: "ECDSA", hash: "SHA-256" },
      publicKey,
      base64url.decode(signature) ?? new Uint8Array(),
      new TextEncoder().encode(`${header}.${claims}`),
    );
    expect(valid).toBe(true);
  });

  it("routes production handles to the production host and reuses the provider token", async () => {
    const ip = freshIp();
    const handle = await createHandle(ip);
    const calls = mockApns(() => new Response(null, { status: 200 }));
    await post("/v1/push", { push_handle: handle, request_id: "r_a" }, ip);
    await post("/v1/push", { push_handle: handle, request_id: "r_b" }, ip);
    expect(calls.map((c) => new URL(c.url).host)).toEqual(["api.push.apple.com", "api.push.apple.com"]);
    expect(calls[0]?.headers.get("authorization")).toBe(calls[1]?.headers.get("authorization"));
  });

  it.each([
    [{ request_id: "r_a" }],
    [{ push_handle: "A".repeat(80), request_id: "r_a" }],
    [{ push_handle: "A".repeat(80), request_id: "../etc" }],
  ])("rejects bad input %j without calling APNs", async (body) => {
    const calls = mockApns(() => new Response(null, { status: 200 }));
    expect((await post("/v1/push", body, freshIp())).status).toBe(400);
    expect(calls).toHaveLength(0);
  });

  it.each([
    [410, "Unregistered", 410],
    [400, "BadDeviceToken", 410],
    [400, "DeviceTokenNotForTopic", 410],
    [429, "TooManyRequests", 429],
    [500, "InternalServerError", 502],
    [400, "BadTopic", 502],
  ])("maps APNs %i %s to %i", async (apnsStatus, reason, status) => {
    const ip = freshIp();
    const handle = await createHandle(ip);
    mockApns(() => apnsError(apnsStatus, reason));
    expect((await post("/v1/push", { push_handle: handle, request_id: "r_a" }, ip)).status).toBe(status);
  });

  it("maps network failures to 502", async () => {
    const ip = freshIp();
    const handle = await createHandle(ip);
    vi.spyOn(globalThis, "fetch").mockRejectedValue(new TypeError("connection reset"));
    expect((await post("/v1/push", { push_handle: handle, request_id: "r_a" }, ip)).status).toBe(502);
  });

  it("retries once with a fresh provider token when APNs says it expired", async () => {
    const ip = freshIp();
    const handle = await createHandle(ip);
    const calls = mockApns((_, i) => (i === 0 ? apnsError(403, "ExpiredProviderToken") : new Response(null, { status: 200 })));
    expect((await post("/v1/push", { push_handle: handle, request_id: "r_a" }, ip)).status).toBe(204);
    expect(calls).toHaveLength(2);
  });
});

describe("rate limits", () => {
  it(`allows ${PUSHES_PER_PHONE} pushes per phone per 10 minutes`, async () => {
    const ip = freshIp();
    const token = randomToken();
    // Two handles for the same phone share one budget.
    const handles = [await createHandle(ip, token), await createHandle(ip, token)];
    const calls = mockApns(() => new Response(null, { status: 200 }));
    for (let i = 0; i < PUSHES_PER_PHONE; i++) {
      const response = await post("/v1/push", { push_handle: handles[i % 2], request_id: `r_${i}` }, freshIp());
      expect(response.status).toBe(204);
    }
    const limited = await post("/v1/push", { push_handle: handles[0], request_id: "r_over" }, freshIp());
    expect(limited.status).toBe(429);
    expect(Number(limited.headers.get("retry-after"))).toBeGreaterThan(500);
    expect(calls).toHaveLength(PUSHES_PER_PHONE);

    // Another phone is unaffected.
    const other = await createHandle(ip);
    expect((await post("/v1/push", { push_handle: other, request_id: "r_x" }, freshIp())).status).toBe(204);
  });

  it(`allows ${PUSHES_PER_IP} pushes per client IP per 10 minutes`, async () => {
    const ip = freshIp();
    const handles: string[] = [];
    for (let i = 0; i < Math.ceil(PUSHES_PER_IP / PUSHES_PER_PHONE) + 1; i++) handles.push(await createHandle(freshIp()));
    mockApns(() => new Response(null, { status: 200 }));
    for (let i = 0; i < PUSHES_PER_IP; i++) {
      const handle = handles[Math.floor(i / PUSHES_PER_PHONE)];
      expect((await post("/v1/push", { push_handle: handle, request_id: `r_${i}` }, ip)).status).toBe(204);
    }
    const fresh = handles[handles.length - 1];
    expect((await post("/v1/push", { push_handle: fresh, request_id: "r_over" }, ip)).status).toBe(429);
    // The same handle from another IP still goes through.
    expect((await post("/v1/push", { push_handle: fresh, request_id: "r_ok" }, freshIp())).status).toBe(204);
  });

  it("uses up the phone's budget too while the client IP is refused", async () => {
    const ip = freshIp();
    const handle = await createHandle(freshIp());
    const calls = mockApns(() => new Response(null, { status: 200 }));
    // Unknown handles count against the IP, and once it is over its limit they get 429, not 400.
    const unknown = { push_handle: "A".repeat(80), request_id: "r_a" };
    for (let i = 0; i < PUSHES_PER_IP; i++) expect((await post("/v1/push", unknown, ip)).status).toBe(400);
    expect((await post("/v1/push", unknown, ip)).status).toBe(429);

    for (let i = 0; i < PUSHES_PER_PHONE; i++) {
      expect((await post("/v1/push", { push_handle: handle, request_id: `r_${i}` }, ip)).status).toBe(429);
    }
    // Both checks run at once, so those refused pushes counted for the phone as well.
    expect((await post("/v1/push", { push_handle: handle, request_id: "r_x" }, freshIp())).status).toBe(429);
    expect(calls).toHaveLength(0);
  });

  it("counts IPv6 clients per /64", async () => {
    const handles: string[] = [];
    for (let i = 0; i <= PUSHES_PER_IP / PUSHES_PER_PHONE; i++) handles.push(await createHandle(freshIp()));
    mockApns(() => new Response(null, { status: 200 }));
    const prefix = "2001:db8:aa:bb";
    for (let i = 0; i < PUSHES_PER_IP; i++) {
      const handle = handles[Math.floor(i / PUSHES_PER_PHONE)];
      const ip = `${prefix}::${(i + 1).toString(16)}`;
      expect((await post("/v1/push", { push_handle: handle, request_id: `r_${i}` }, ip)).status).toBe(204);
    }
    const last = handles[handles.length - 1];
    expect((await post("/v1/push", { push_handle: last, request_id: "r_over" }, `${prefix}:1:2:3:4`)).status).toBe(429);
  });
});
