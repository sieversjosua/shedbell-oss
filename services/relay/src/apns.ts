/**
 * APNs delivery: ES256 provider token (WebCrypto) and one HTTP/2 request per push.
 * The payloads are fixed (docs/protocol.md, "Push (APNs)"); only the request ids vary.
 */

import * as base64url from "./base64url";
import type { Env } from "./env";
import { tail, type Target } from "./validate";

/** APNs rejects provider tokens older than an hour and throttles refreshes faster than 20 min. */
const TOKEN_LIFETIME_MS = 45 * 60 * 1000;
/** A push that can't be delivered within 10 minutes is stale: the request may be long gone. */
const EXPIRATION_S = 600;
const DEFAULT_TOPIC = "com.shedbell.app";

export type Outcome =
  /** Delivered to APNs. */
  | { kind: "sent" }
  /** The token is gone for good: the shed should drop the device. */
  | { kind: "gone"; reason: string }
  /** APNs throttled this token. */
  | { kind: "throttled" }
  /** Anything else: our config, Apple, or the network. */
  | { kind: "failed"; status: number; reason: string };

/** APNs reasons that mean "this token will never work again" (mapped to 410 for the shed). */
const GONE_REASONS = new Set(["BadDeviceToken", "Unregistered", "DeviceTokenNotForTopic", "ExpiredToken"]);

export interface Message {
  type: "alert" | "background";
  /** APNs only takes background pushes at priority 5. */
  priority: "10" | "5";
  payload: string;
}

/** An agent needs the human. */
export function call(requestId: string): Message {
  return {
    type: "alert",
    priority: "10",
    payload: JSON.stringify({
      aps: {
        alert: { title: "Shedbell", body: "An agent needs you" },
        sound: "default",
        "interruption-level": "time-sensitive",
        "thread-id": "shedbell",
      },
      request_id: requestId,
    }),
  };
}

/** These requests are closed: the app removes their notifications. Shows and plays nothing. */
export function takeBack(requestIds: string[]): Message {
  return {
    type: "background",
    priority: "5",
    payload: JSON.stringify({ aps: { "content-available": 1 }, closed_request_ids: requestIds }),
  };
}

interface CachedToken {
  id: string;
  jwt: string;
  issuedAt: number;
}

let cachedToken: CachedToken | null = null;
const signingKeys = new Map<string, Promise<CryptoKey>>();

/** Forgets the cached provider token (APNs said it expired or is invalid). */
export function resetProviderToken(): void {
  cachedToken = null;
}

function importSigningKey(pem: string): Promise<CryptoKey> {
  let key = signingKeys.get(pem);
  if (!key) {
    const body = pem
      .replace(/\\n/g, "\n")
      .replace(/-----(BEGIN|END) PRIVATE KEY-----/g, "")
      .replace(/\s+/g, "");
    const der = base64url.decode(body);
    if (!der) throw new Error("APNS_KEY_P8 is not a PEM-encoded PKCS#8 key");
    key = crypto.subtle.importKey("pkcs8", der, { name: "ECDSA", namedCurve: "P-256" }, false, ["sign"]);
    // Don't cache a failed import: the next request may come after a secret fix.
    key.catch(() => signingKeys.delete(pem));
    signingKeys.set(pem, key);
  }
  return key;
}

/** A provider JWT, reused for 45 minutes per (team, key). */
export async function providerToken(env: Env, now = Date.now()): Promise<string> {
  const id = `${env.APNS_TEAM_ID}.${env.APNS_KEY_ID}`;
  if (cachedToken && cachedToken.id === id && now - cachedToken.issuedAt < TOKEN_LIFETIME_MS) {
    return cachedToken.jwt;
  }
  const key = await importSigningKey(env.APNS_KEY_P8);
  const text = new TextEncoder();
  const header = base64url.encode(text.encode(JSON.stringify({ alg: "ES256", kid: env.APNS_KEY_ID })));
  const claims = base64url.encode(
    text.encode(JSON.stringify({ iss: env.APNS_TEAM_ID, iat: Math.floor(now / 1000) })),
  );
  const input = `${header}.${claims}`;
  // WebCrypto's ECDSA output is already the raw r ‖ s form that JWS ES256 wants.
  const signature = await crypto.subtle.sign({ name: "ECDSA", hash: "SHA-256" }, key, text.encode(input));
  const jwt = `${input}.${base64url.encode(new Uint8Array(signature))}`;
  cachedToken = { id, jwt, issuedAt: now };
  return jwt;
}

function origin(env: Env, environment: Target["environment"]): string {
  if (env.APNS_ENDPOINT) return env.APNS_ENDPOINT.replace(/\/+$/, "");
  return environment === "development" ? "https://api.sandbox.push.apple.com" : "https://api.push.apple.com";
}

async function reasonOf(response: Response): Promise<string> {
  try {
    const body: unknown = await response.json();
    if (typeof body === "object" && body !== null && "reason" in body && typeof body.reason === "string") {
      return body.reason;
    }
  } catch {
    // APNs always sends JSON on errors; anything else is reported by status alone.
  }
  return `HTTP ${response.status}`;
}

/** Sends `message` to `target`. Retries once with a fresh provider token. */
export async function send(env: Env, target: Target, message: Message): Promise<Outcome> {
  for (let attempt = 0; attempt < 2; attempt++) {
    let response: Response;
    try {
      response = await fetch(`${origin(env, target.environment)}/3/device/${target.apns_token}`, {
        method: "POST",
        headers: {
          authorization: `bearer ${await providerToken(env)}`,
          "apns-topic": env.APNS_TOPIC || DEFAULT_TOPIC,
          "apns-push-type": message.type,
          "apns-priority": message.priority,
          "apns-expiration": String(Math.floor(Date.now() / 1000) + EXPIRATION_S),
          "content-type": "application/json",
        },
        body: message.payload,
      });
    } catch (error) {
      return { kind: "failed", status: 0, reason: error instanceof Error ? error.message : String(error) };
    }
    if (response.ok) return { kind: "sent" };
    const reason = await reasonOf(response);
    if (response.status === 410 || GONE_REASONS.has(reason)) return { kind: "gone", reason };
    if (response.status === 429) return { kind: "throttled" };
    if (response.status === 403 && (reason === "ExpiredProviderToken" || reason === "InvalidProviderToken")) {
      resetProviderToken();
      if (attempt === 0) continue;
    }
    console.log(`[apns] ${response.status} ${reason} for ${tail(target.apns_token)} (${target.environment})`);
    return { kind: "failed", status: response.status, reason };
  }
  return { kind: "failed", status: 403, reason: "provider token rejected" };
}
