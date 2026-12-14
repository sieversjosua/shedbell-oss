/**
 * Shedbell push relay (docs/protocol.md, "Push relay"). Stateless: the APNs token travels inside
 * an encrypted push handle that only this relay can open, so sheds never hold the app's APNs key
 * or a raw device token.
 *
 *   POST /v1/handles {apns_token, environment} → {push_handle}
 *   POST /v1/push    {push_handle, request_id} → 204 | 410 (token gone) | 429 (rate-limited)
 */

import * as apns from "./apns";
import type { Env } from "./env";
import { handleKey, open, seal } from "./handle";
import { digest, HANDLES_PER_IP, hit, ipKey, PUSHES_PER_IP, PUSHES_PER_PHONE } from "./ratelimit";
import { MAX_BODY_BYTES, parsePush, parseTarget, tail, type Parsed } from "./validate";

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

  const byIp = await hit(env, `push-ip:${clientIp(request)}`, PUSHES_PER_IP);
  if (!byIp.allowed) return limited(byIp.retryAfter);

  const target = await open(await handleKey(env.HANDLE_KEY), input.value.push_handle);
  if (!target) return error(400, "unknown push_handle");

  // Counted per phone (all handles for one token share the budget), which is at least as strict
  // as per handle.
  const byPhone = await hit(env, `push-phone:${await digest(target.apns_token)}`, PUSHES_PER_PHONE);
  if (!byPhone.allowed) return limited(byPhone.retryAfter);

  const outcome = await apns.send(env, target, input.value.request_id);
  const who = `${input.value.request_id} → ${tail(input.value.push_handle)}`;
  switch (outcome.kind) {
    case "sent":
      console.log(`[push] sent ${who}`);
      return new Response(null, { status: 204 });
    case "gone":
      console.log(`[push] gone (${outcome.reason}) ${who}`);
      return error(410, outcome.reason);
    case "throttled":
      console.log(`[push] APNs throttled ${who}`);
      return limited(60);
    case "failed":
      console.log(`[push] failed (${outcome.status} ${outcome.reason}) ${who}`);
      return error(502, "APNs delivery failed");
  }
}

export default {
  async fetch(request, env): Promise<Response> {
    const { pathname } = new URL(request.url);
    const route = pathname === "/v1/handles" ? createHandle : pathname === "/v1/push" ? push : null;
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
