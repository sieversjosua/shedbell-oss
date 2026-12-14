/**
 * Push handles: `base64url(nonce ‖ AES-256-GCM(HANDLE_KEY, {apns_token, environment}))` with a
 * random 96-bit nonce. The relay stores nothing; a handle is only useful to this relay and can only
 * push the fixed payload to one phone.
 */

import * as base64url from "./base64url";
import { parseTarget, type Target } from "./validate";

const NONCE_BYTES = 12;
const TAG_BYTES = 16;

const keys = new Map<string, Promise<CryptoKey>>();

/** Imports HANDLE_KEY (32 bytes, base64 or base64url). Throws on a misconfigured secret. */
export function handleKey(secret: string): Promise<CryptoKey> {
  let key = keys.get(secret);
  if (!key) {
    const raw = base64url.decode(secret);
    if (!raw || raw.length !== 32) throw new Error("HANDLE_KEY must be 32 bytes, base64-encoded");
    key = crypto.subtle.importKey("raw", raw, { name: "AES-GCM" }, false, ["encrypt", "decrypt"]);
    keys.set(secret, key);
  }
  return key;
}

export async function seal(key: CryptoKey, target: Target): Promise<string> {
  const nonce = crypto.getRandomValues(new Uint8Array(NONCE_BYTES));
  const plaintext = new TextEncoder().encode(
    JSON.stringify({ apns_token: target.apns_token, environment: target.environment }),
  );
  const sealed = new Uint8Array(await crypto.subtle.encrypt({ name: "AES-GCM", iv: nonce }, key, plaintext));
  const out = new Uint8Array(NONCE_BYTES + sealed.length);
  out.set(nonce, 0);
  out.set(sealed, NONCE_BYTES);
  return base64url.encode(out);
}

/** The handle's target, or null if it wasn't sealed with this key (or was tampered with). */
export async function open(key: CryptoKey, handle: string): Promise<Target | null> {
  const bytes = base64url.decode(handle);
  if (!bytes || bytes.length <= NONCE_BYTES + TAG_BYTES) return null;
  let plaintext: ArrayBuffer;
  try {
    plaintext = await crypto.subtle.decrypt(
      { name: "AES-GCM", iv: bytes.subarray(0, NONCE_BYTES) },
      key,
      bytes.subarray(NONCE_BYTES),
    );
  } catch {
    return null;
  }
  let body: unknown;
  try {
    body = JSON.parse(new TextDecoder().decode(plaintext));
  } catch {
    return null;
  }
  const parsed = parseTarget(body);
  return parsed.ok ? parsed.value : null;
}
