/**
 * Shedbell push relay (docs/protocol.md, "Push relay"). Stateless: the APNs token travels inside
 * an encrypted push handle that only this relay can open, so sheds never hold the app's APNs key
 * or a raw device token.
 *
 *   POST /v1/handles {apns_token, environment} → {push_handle}
 *   POST /v1/push    {push_handle, request_id} → 204 | 410 (token gone) | 429 (rate-limited)
 *   POST /v1/take-back {push_handle, request_ids} → the same; removes those notifications silently
 */

import * as apns from "./apns";
import type { Env } from "./env";
import { handleKey, open, seal } from "./handle";
import { digest, HANDLES_PER_IP, hit, ipKey, PUSHES_PER_IP, PUSHES_PER_PHONE, type Verdict } from "./ratelimit";
import { MAX_BODY_BYTES, parsePush, parseTakeBack, parseTarget, tail, type Parsed, type Target } from "./validate";

export { RateLimiter } from "./ratelimit";

function json(status: number, body: unknown, headers: Record<string, string> = {}): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json", ...headers },
  });
}

function error(status: number, message: string, headers: Record<string, string> = {}): Response {
  return json(status, { error: message }, headers);
}

function limited(retryAfter: number): Response {
  return error(429, "rate limited", { "retry-after": String(retryAfter) });
}

/** The JSON body, or an error response. Rejects oversized bodies before parsing. */
async function readJson(request: Request): Promise<Parsed<unknown>> {
  const declared = Number(request.headers.get("content-length") ?? "0");
  if (declared > MAX_BODY_BYTES) return { ok: false, error: "body too large" };
  const text = await request.text();
  if (text.length > MAX_BODY_BYTES) return { ok: false, error: "body too large" };
  try {
    return { ok: true, value: JSON.parse(text) };
  } catch {
    return { ok: false, error: "body must be JSON" };
  }
}

function clientIp(request: Request): string {
  return ipKey(request.headers.get("cf-connecting-ip") ?? "unknown");
}

async function createHandle(request: Request, env: Env): Promise<Response> {
  const verdict = await hit(env, `handles-ip:${clientIp(request)}`, HANDLES_PER_IP);
  if (!verdict.allowed) return limited(verdict.retryAfter);
  const body = await readJson(request);
  if (!body.ok) return error(400, body.error);
  const target = parseTarget(body.value);
  if (!target.ok) return error(400, target.error);
  const handle = await seal(await handleKey(env.HANDLE_KEY), target.value);
  console.log(`[handles] issued for ${tail(target.value.apns_token)} (${target.value.environment})`);
  return json(200, { push_handle: handle });
}

async function push(request: Request, env: Env): Promise<Response> {
  const body = await readJson(request);
  if (!body.ok) return error(400, body.error);
  const input = parsePush(body.value);
  if (!input.ok) return error(400, input.error);

  return deliver(request, env, "push", input.value.push_handle, apns.call(input.value.request_id), input.value.request_id);
}

async function takeBack(request: Request, env: Env): Promise<Response> {
  const body = await readJson(request);
  if (!body.ok) return error(400, body.error);
  const input = parseTakeBack(body.value);
  if (!input.ok) return error(400, input.error);
  const ids = input.value.request_ids;
  return deliver(request, env, "take-back", input.value.push_handle, apns.takeBack(ids), ids.join(","));
}

/**
 * Opens `handle` and counts one attempt against its phone. Null if the handle isn't ours. Counted per
 * phone (all handles for one token share the budget), which is at least as strict as per handle.
 */
async function openAndCount(env: Env, kind: string, handle: string): Promise<{ target: Target; verdict: Verdict } | null> {
  const target = await open(await handleKey(env.HANDLE_KEY), handle);
  if (!target) return null;
  return { target, verdict: await hit(env, `${kind}-phone:${await digest(target.apns_token)}`, PUSHES_PER_PHONE) };
}

/** Each kind has its own budget, so taking notifications back never costs a call. */
async function deliver(
  request: Request,
  env: Env,
  kind: "push" | "take-back",
  handle: string,
  message: apns.Message,
  what: string,
): Promise<Response> {
  // Each check is a round trip to a Durable Object, so both run at once. A refused IP therefore uses up
  // the phone's budget too. allSettled, not all: answering while a check is still running could cancel it
  // before it has counted.
  const [byIp, byPhone] = await Promise.allSettled([
    hit(env, `${kind}-ip:${clientIp(request)}`, PUSHES_PER_IP),
    openAndCount(env, kind, handle),
  ]);
  if (byIp.status === "rejected") throw byIp.reason;
  if (!byIp.value.allowed) return limited(byIp.value.retryAfter);
  if (byPhone.status === "rejected") throw byPhone.reason;
  if (!byPhone.value) return error(400, "unknown push_handle");
  const { target, verdict } = byPhone.value;
  if (!verdict.allowed) return limited(verdict.retryAfter);

  const outcome = await apns.send(env, target, message);
  const who = `${what} → ${tail(handle)}`;
  switch (outcome.kind) {
    case "sent":
      console.log(`[${kind}] sent ${who}`);
      return new Response(null, { status: 204 });
    case "gone":
      console.log(`[${kind}] gone (${outcome.reason}) ${who}`);
      return error(410, outcome.reason);
    case "throttled":
      console.log(`[${kind}] APNs throttled ${who}`);
      return limited(60);
    case "failed":
      console.log(`[${kind}] failed (${outcome.status} ${outcome.reason}) ${who}`);
      return error(502, "APNs delivery failed");
  }
}

const routes = new Map([
  ["/v1/handles", createHandle],
  ["/v1/push", push],
  ["/v1/take-back", takeBack],
]);

export default {
  async fetch(request, env): Promise<Response> {
    const { pathname } = new URL(request.url);
    const route = routes.get(pathname);
    if (!route) return error(404, "not found");
    if (request.method !== "POST") return error(405, "use POST", { allow: "POST" });
    try {
      return await route(request, env);
    } catch (e) {
      // Misconfiguration (bad HANDLE_KEY or APNs key). Never echo details to clients.
      console.log(`[relay] internal error: ${e instanceof Error ? e.message : String(e)}`);
      return error(500, "relay misconfigured");
    }
  },
} satisfies ExportedHandler<Env>;
