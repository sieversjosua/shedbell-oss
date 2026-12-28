# Shedbell push relay

A small, stateless Cloudflare Worker that lets sheds send Shedbell's push notification without
holding the app's APNs key. Contract: `docs/protocol.md`, section "Push relay".

| method | path | body | response |
|---|---|---|---|
| POST | `/v1/handles` | `{apns_token, environment}` | `{push_handle}` |
| POST | `/v1/push` | `{push_handle, request_id}` | 204 · 410 token gone · 429 rate-limited · 400 bad input · 502 APNs failed |
| POST | `/v1/take-back` | `{push_handle, request_ids}` | as above |

How it works:

- The app sends its APNs token to `/v1/handles` and gets back a **push handle**:
  `base64url(nonce ‖ AES-256-GCM(HANDLE_KEY, {apns_token, environment}))` with a random 96-bit nonce.
  Only this relay can open it. The app registers the handle with the shed.
- The shed posts `{push_handle, request_id}` to `/v1/push`. The relay opens the handle, builds the fixed
  alert itself ("An agent needs you" + the request id, nothing else), signs an ES256 provider token
  (WebCrypto, cached 45 min), and sends it to APNs with `apns-priority: 10`, `apns-push-type: alert`,
  a 10-minute `apns-expiration`, and topic `com.shedbell.app`.
- `/v1/take-back` sends a silent background push (`apns-priority: 5`) naming closed requests, so the app
  removes their notifications. It has rate limits of its own, equal to those for pushes.
- APNs 410 / `BadDeviceToken` / `Unregistered` / `DeviceTokenNotForTopic` / `ExpiredToken` → 410, and the
  shed drops the device.
- Nothing is stored except rate-limit counters: one Durable Object per key (a hash of the APNs token, or
  the client IP / IPv6 /64), holding at most 20 or 120 timestamps and deleting itself 10 minutes after
  its last hit. Logs show only the last 6 characters of tokens and handles.

**Rate limits** (per 10 minutes): 20 pushes per phone, 120 pushes per client IP, 60 handle requests per
client IP. The phone and IP limits are checked at once to save a round trip, so a push refused for its
client IP still counts against the phone.

Why a Durable Object and not the Workers Rate Limiting binding: the binding only offers 10 s
or 60 s periods and counts per Cloudflare location (eventually consistent), while the contract asks for
exact 10-minute windows. A SQLite-backed Durable Object is one strongly consistent counter per key,
works on the free plan, and costs one extra subrequest per check.

## Develop and test

```sh
cd services/relay
npm install
npm test            # vitest in the Workers runtime: seal/open, validation, rate limits, APNs mapping (mocked)
npm run typecheck   # tsc --noEmit, strict
../../scripts/relay-e2e.sh   # wrangler dev + the daemon's relay client + a mock APNs, all local
```

`npm run dev` starts `wrangler dev`; put throwaway values in `.dev.vars` (git-ignored):

```sh
HANDLE_KEY=<openssl rand -base64 32>
APNS_KEY_ID=TESTKEY123
APNS_TEAM_ID=TESTTEAM12
APNS_KEY_P8="-----BEGIN PRIVATE KEY-----\n...\n-----END PRIVATE KEY-----\n"
APNS_ENDPOINT=http://127.0.0.1:8789   # test only: send "APNs" requests to a local mock
```

`APNS_ENDPOINT` must never be set in production.

## Deploy

Use a domain in your Cloudflare account. Set `routes` in `wrangler.toml` to your chosen
hostname and `APNS_TOPIC` to your iOS bundle ID. You need your Apple Developer team ID
and an APNs signing key for that team. Keep the key outside the repository.

```sh
cd services/relay
npm install
npx wrangler login                     # browser login to the Cloudflare account

# 1. First deploy. Creates the Worker, the RateLimiter Durable Object, and (custom_domain = true)
#    the DNS record + certificate for your hostname. Until step 2 it answers 500.
npx wrangler deploy

# 2. Secrets. HANDLE_KEY: generate once and keep it (password manager). Changing it invalidates every
#    handle; the app re-fetches its handle within 7 days, sooner on reinstall.
openssl rand -base64 32 | npx wrangler secret put HANDLE_KEY
npx wrangler secret put APNS_KEY_P8 < '/path/to/AuthKey_<KEY_ID>.p8'
printf '<KEY_ID>' | npx wrangler secret put APNS_KEY_ID
printf '<TEAM_ID>' | npx wrangler secret put APNS_TEAM_ID

# 3. Smoke test: validation answers without touching APNs.
curl -si -X POST https://push.example.com/v1/push -H 'content-type: application/json' -d '{}'
#    → HTTP/2 400 {"error":"push_handle is malformed"}
```

4. Configure the app and each host as described below, then restart Shedbell. If a host has
   `~/.shedbell/apns.json`, move it aside to disable direct delivery.
5. Install an app build with relay support, open it once (it fetches a handle and re-registers), then
   create a request (`shedbell request "relay test"`). The shed logs `[push] sent r_… via relay`; the
   Worker's logs (`npx wrangler tail`) show `[push] sent r_… → …xxxxxx`. TestFlight builds use the
   production APNs environment, Xcode debug builds the sandbox; the handle carries which one.

The first real push is also the check that Workers' outbound `fetch` reaches APNs over HTTP/2 from
Cloudflare's network; if it fails, `wrangler tail` shows `[push] failed (…)`.

## Self-hosting

APNs keys belong to the Apple team that ships the app, so a self-hosted relay only makes sense with your
own build of the iOS app (your bundle id and APNs key):

1. Deploy as above with your own key, team ID, and route (edit `routes` in `wrangler.toml`), and set
   `APNS_TOPIC` in `wrangler.toml` to your bundle id.
2. Point the app at it: change `PushRelay.defaultURL` in `apps/ios/Shedbell/Push/PushRegistrar.swift`,
   or for testing launch it with `-relayURL https://push.example.com`.
3. Point each shed at it: `~/.shedbell/push.json` = `{"relay": "https://push.example.com"}`.

Without a relay at all, a shed can push directly: put the key in `~/.shedbell/apns.json` (see
`crates/shedbell/src/push.rs`). `{"relay": ""}` in `push.json` turns pushes off.
