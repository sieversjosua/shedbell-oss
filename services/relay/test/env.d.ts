import type { Env as RelayEnv } from "../src/env";

declare global {
  namespace Cloudflare {
    interface Env extends RelayEnv {
      /** Public half of the throwaway APNs key from vitest.config.ts (JWK JSON). */
      TEST_APNS_PUBLIC_JWK: string;
    }
    interface GlobalProps {
      mainModule: typeof import("../src/index");
    }
  }
}
