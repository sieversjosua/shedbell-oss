import type { RateLimiter } from "./ratelimit";

/** Bindings and secrets of the relay Worker (see wrangler.toml and README.md). */
export interface Env {
  /** Contents of the APNs auth key (.p8, PKCS#8 PEM). Secret. */
  APNS_KEY_P8: string;
  /** Key ID of that key (10 characters). Secret. */
  APNS_KEY_ID: string;
  /** Apple Developer team ID. Secret. */
  APNS_TEAM_ID: string;
  /** 32 random bytes, base64 or base64url (`openssl rand -base64 32`). Secret. */
  HANDLE_KEY: string;
  /** APNs topic (the iOS bundle id). */
  APNS_TOPIC?: string;
  /**
   * Test only: send every push to this origin (e.g. `http://127.0.0.1:8789`) instead of Apple's
   * hosts. Never set it in production.
   */
  APNS_ENDPOINT?: string;
  RATE_LIMITER: DurableObjectNamespace<RateLimiter>;
}
