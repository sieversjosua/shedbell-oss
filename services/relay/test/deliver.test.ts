/** How `deliver` runs its two limit checks. The limiter is scripted here; relay.test.ts uses the real one. */

import { env } from "cloudflare:test";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";

import { handleKey, seal } from "../src/handle";
import relay from "../src/index";
import { hit, type Verdict } from "../src/ratelimit";

vi.mock("../src/ratelimit", async (original) => ({
  ...(await original<typeof import("../src/ratelimit")>()),
  hit: vi.fn(),
}));

type Check = "ip" | "phone";

const allowed: Verdict = { allowed: true, retryAfter: 0 };
const refused = (retryAfter: number): Verdict => ({ allowed: false, retryAfter });
const unknownHandle = "A".repeat(80);

/** Answers each limit check with `answer` and returns the checks in the order they started. */
function limiter(answer: (check: Check) => Promise<Verdict>): Check[] {
  const started: Check[] = [];
  vi.mocked(hit).mockImplementation((_env, key) => {
    const check = key.includes("-ip:") ? "ip" : "phone";
    started.push(check);
    return answer(check);
  });
  return started;
}

async function validHandle(): Promise<string> {
  return seal(await handleKey(env.HANDLE_KEY), { apns_token: "ab".repeat(32), environment: "production" });
}

async function deliver(handle: string, path = "/v1/push"): Promise<Response> {
  const ids = path === "/v1/push" ? { request_id: "r_a" } : { request_ids: ["r_a"] };
  const request = new Request<unknown, IncomingRequestCfProperties>(`https://push.shedbell.com${path}`, {
    method: "POST",
    headers: { "cf-connecting-ip": "198.51.100.1" },
    body: JSON.stringify({ push_handle: handle, ...ids }),
  });
  return relay.fetch(request, env);
}

let apns: ReturnType<typeof mockApns>;
function mockApns() {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async () => new Response(null, { status: 200 }));
}

beforeEach(() => {
  apns = mockApns();
});
afterEach(() => vi.restoreAllMocks());

describe("limit checks", () => {
  it.each(["/v1/push", "/v1/take-back"])("%s waits for both at once, and for both before APNs", async (path) => {
    const allow: Partial<Record<Check, () => void>> = {};
    const started = limiter((check) => new Promise((resolve) => (allow[check] = () => resolve(allowed))));
    const response = deliver(await validHandle(), path);

    // Neither has answered yet.
    await vi.waitFor(() => expect(started).toEqual(["ip", "phone"]), { timeout: 4000 });
    allow.phone?.();
    await scheduler.wait(0);
    expect(apns).not.toHaveBeenCalled();
    allow.ip?.();
    expect((await response).status).toBe(204);
    expect(apns).toHaveBeenCalledTimes(1);
  });

  it("reports the IP's refusal before the phone's", async () => {
    limiter(async (check) => refused(check === "ip" ? 11 : 22));
    const response = await deliver(await validHandle());
    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("11");
    expect(apns).not.toHaveBeenCalled();
  });

  it("reports the phone's refusal when the IP is fine", async () => {
    limiter(async (check) => (check === "ip" ? allowed : refused(22)));
    const response = await deliver(await validHandle());
    expect(response.status).toBe(429);
    expect(response.headers.get("retry-after")).toBe("22");
    expect(apns).not.toHaveBeenCalled();
  });

  it.each([
    [allowed, 400],
    [refused(11), 429],
  ])("counts an unknown handle against the IP only (%j → %i)", async (verdict, status) => {
    const started = limiter(async () => verdict);
    expect((await deliver(unknownHandle)).status).toBe(status);
    expect(started).toEqual(["ip"]);
  });
});

describe("a failing limiter", () => {
  const unhandled = vi.fn((event: PromiseRejectionEvent) => event.preventDefault());
  beforeEach(() => {
    unhandled.mockClear();
    addEventListener("unhandledrejection", unhandled);
  });
  afterEach(() => removeEventListener("unhandledrejection", unhandled));

  it.each<[string, Check[]]>([
    ["IP", ["ip"]],
    ["phone", ["phone"]],
    ["IP and phone", ["ip", "phone"]],
  ])("answers 500 and calls nobody when the %s check throws", async (_, failing) => {
    limiter(async (check) => {
      if (failing.includes(check)) throw new Error("limiter down");
      return allowed;
    });
    const response = await deliver(await validHandle());
    expect(response.status).toBe(500);
    expect(await response.json()).toEqual({ error: "relay misconfigured" });
    await scheduler.wait(0);
    expect(unhandled).not.toHaveBeenCalled();
    expect(apns).not.toHaveBeenCalled();
  });

  it("still answers 429 when the IP is refused and the phone check throws", async () => {
    limiter(async (check) => {
      if (check === "phone") throw new Error("limiter down");
      return refused(11);
    });
    expect((await deliver(await validHandle())).status).toBe(429);
    await scheduler.wait(0);
    expect(unhandled).not.toHaveBeenCalled();
  });

  it("lets the IP check finish counting before answering for a failed phone check", async () => {
    const events: string[] = [];
    limiter(async (check) => {
      if (check === "phone") throw new Error("limiter down");
      await scheduler.wait(0);
      events.push("ip counted");
      return allowed;
    });
    const response = await deliver(await validHandle());
    events.push(`answered ${response.status}`);
    expect(events).toEqual(["ip counted", "answered 500"]);
  });
});
