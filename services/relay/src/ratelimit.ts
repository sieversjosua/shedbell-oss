/**
 * Sliding-window rate limits, one Durable Object per key (a hashed token or a client IP prefix).
 *
 * Why a Durable Object and not the Workers Rate Limiting binding: the binding only supports
 * 10 s or 60 s periods and counts per Cloudflare location, but the contract asks for exact limits
 * over 10 minutes. A Durable Object is a single strongly consistent counter per key. Each one keeps
 * at most `limit` timestamps and deletes itself (via an alarm) once its window is empty, so the
 * relay holds no lasting state.
 */

import { DurableObject } from "cloudflare:workers";

import type { Env } from "./env";

export const WINDOW_MS = 10 * 60 * 1000;
export const PUSHES_PER_PHONE = 20;
export const PUSHES_PER_IP = 120;
export const HANDLES_PER_IP = 60;

export interface Verdict {
  allowed: boolean;
  /** Seconds until the next attempt can succeed (0 when allowed). */
  retryAfter: number;
}

export class RateLimiter extends DurableObject<Env> {
  private hits: number[] | null = null;

  /** Records one attempt if fewer than `limit` happened in the last `windowMs`. */
  async hit(limit: number, windowMs: number = WINDOW_MS): Promise<Verdict> {
    const now = Date.now();
    this.hits ??= (await this.ctx.storage.get<number[]>("hits")) ?? [];
    const recent = this.hits.filter((t) => now - t < windowMs);
    const oldest = recent[0];
    if (recent.length >= limit && oldest !== undefined) {
      this.hits = recent;
      return { allowed: false, retryAfter: Math.max(1, Math.ceil((oldest + windowMs - now) / 1000)) };
    }
    recent.push(now);
    this.hits = recent;
    await this.ctx.storage.put("hits", recent);
    await this.ctx.storage.setAlarm(now + windowMs);
    return { allowed: true, retryAfter: 0 };
  }

  /** Fires one window after the latest hit: nothing left to remember. */
  override async alarm(): Promise<void> {
    this.hits = null;
    await this.ctx.storage.deleteAll();
  }
}

/** Checks and counts one attempt against the limiter named `key`. */
export function hit(env: Env, key: string, limit: number): Promise<Verdict> {
  return env.RATE_LIMITER.get(env.RATE_LIMITER.idFromName(key)).hit(limit, WINDOW_MS);
}

/** IPv4 as is; IPv6 reduced to its /64, since one host usually owns a whole /64. */
export function ipKey(ip: string): string {
  if (!ip.includes(":")) return ip;
  const [head = "", rest] = ip.split("::", 2);
  const left = head ? head.split(":") : [];
  const right = rest ? rest.split(":") : [];
  const missing = rest === undefined ? 0 : 8 - left.length - right.length;
  const groups = [...left, ...Array<string>(Math.max(0, missing)).fill("0"), ...right];
  return `${groups
    .slice(0, 4)
    .map((g) => (parseInt(g || "0", 16) || 0).toString(16))
    .join(":")}::/64`;
}

/** Short stable digest for limiter names, so raw tokens never become object names. */
export async function digest(text: string): Promise<string> {
  const hash = new Uint8Array(await crypto.subtle.digest("SHA-256", new TextEncoder().encode(text)));
  return Array.from(hash.subarray(0, 16), (b) => b.toString(16).padStart(2, "0")).join("");
}
