import { generateKeyPairSync, randomBytes } from "node:crypto";

import { cloudflareTest } from "@cloudflare/vitest-plugin";
import { defineConfig } from "vitest/config";

// Throwaway keys: tests sign real ES256 provider tokens and verify them against the public half.
const apnsKey = generateKeyPairSync("ec", { namedCurve: "P-256" });

export default defineConfig({
  // The Workers runtime can't read Vitest's on-disk module cache (vitest 5 + vitest-plugin 1.4).
  test: { fsModuleCache: false },
  plugins: [
    cloudflareTest({
      wrangler: { configPath: "./wrangler.toml" },
      miniflare: {
        bindings: {
          APNS_KEY_P8: apnsKey.privateKey.export({ type: "pkcs8", format: "pem" }).toString(),
          APNS_KEY_ID: "TESTKEY123",
          APNS_TEAM_ID: "TESTTEAM12",
          HANDLE_KEY: randomBytes(32).toString("base64"),
          TEST_APNS_PUBLIC_JWK: JSON.stringify(apnsKey.publicKey.export({ format: "jwk" })),
        },
      },
    }),
  ],
});
