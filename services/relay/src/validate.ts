/** Input validation for the relay's two endpoints (docs/protocol.md, "Push relay"). */

export type Environment = "development" | "production";

export interface Target {
  apns_token: string;
  environment: Environment;
}

export interface PushInput {
  push_handle: string;
  request_id: string;
}

export interface TakeBackInput {
  push_handle: string;
  request_ids: string[];
}

/** Most requests one take-back may name. */
export const MAX_TAKE_BACK = 20;

export type Parsed<T> = { ok: true; value: T } | { ok: false; error: string };

/** Requests larger than this are rejected before parsing. */
export const MAX_BODY_BYTES = 4096;

const TOKEN = /^[0-9a-f]{64,200}$/;
const REQUEST_ID = /^r_[0-9a-z]{1,32}$/;
const HANDLE = /^[A-Za-z0-9_-]{40,1024}$/;

function isRecord(value: unknown): value is Record<string, unknown> {
  return typeof value === "object" && value !== null && !Array.isArray(value);
}

export function isEnvironment(value: unknown): value is Environment {
  return value === "development" || value === "production";
}

/** `{apns_token, environment}`; the token is hex (case-insensitive) and normalized to lowercase. */
export function parseTarget(body: unknown): Parsed<Target> {
  if (!isRecord(body)) return { ok: false, error: "body must be a JSON object" };
  const { apns_token: token, environment } = body;
  if (typeof token !== "string" || !TOKEN.test(token.toLowerCase())) {
    return { ok: false, error: "apns_token must be a hex APNs device token" };
  }
  if (!isEnvironment(environment)) {
    return { ok: false, error: 'environment must be "development" or "production"' };
  }
  return { ok: true, value: { apns_token: token.toLowerCase(), environment } };
}

/** `{push_handle, request_id}`. */
export function parsePush(body: unknown): Parsed<PushInput> {
  if (!isRecord(body)) return { ok: false, error: "body must be a JSON object" };
  const { push_handle: handle, request_id: id } = body;
  if (typeof handle !== "string" || !HANDLE.test(handle)) {
    return { ok: false, error: "push_handle is malformed" };
  }
  if (typeof id !== "string" || !REQUEST_ID.test(id)) {
    return { ok: false, error: "request_id must match ^r_[0-9a-z]{1,32}$" };
  }
  return { ok: true, value: { push_handle: handle, request_id: id } };
}

/** `{push_handle, request_ids}`. */
export function parseTakeBack(body: unknown): Parsed<TakeBackInput> {
  if (!isRecord(body)) return { ok: false, error: "body must be a JSON object" };
  const { push_handle: handle, request_ids: ids } = body;
  if (typeof handle !== "string" || !HANDLE.test(handle)) {
    return { ok: false, error: "push_handle is malformed" };
  }
  const isId = (id: unknown): id is string => typeof id === "string" && REQUEST_ID.test(id);
  if (!Array.isArray(ids) || ids.length === 0 || ids.length > MAX_TAKE_BACK || !ids.every(isId)) {
    return { ok: false, error: `request_ids must be 1 to ${MAX_TAKE_BACK} ids matching ^r_[0-9a-z]{1,32}$` };
  }
  return { ok: true, value: { push_handle: handle, request_ids: ids } };
}

/** Last characters of a token or handle, for logs. Never log them in full. */
export function tail(secret: string): string {
  return `…${secret.slice(-6)}`;
}
