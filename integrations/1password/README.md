# 1Password Agentic Autofill preview

This is an opt-in adapter for a trusted browser controller and the Shedbell daemon. A person reviews the site and task on their iPhone, selects 1Password in the iOS share sheet and chooses the login there. The controller checks the result with 1Password and requests one fill in the original tab. It discards the reference. The agent can use the resulting browser session.

The [partner preview](https://www.1password.dev/agentic-autofill/partners) currently grants access for 30 days. Shedbell limits its own use to one fill per request. A website can keep a user signed in for longer. A second page requiring another fill needs a new request. Disconnecting 1Password revokes the whole integration and does not sign out of websites.

## Try it locally

Run the Debug iPhone scheme with launch arguments `-demoMode YES -demoApproval YES -openRequest r_opdemo`. The sample account stays on the device. The demo simulates account selection and never calls 1Password. Restart the demo to repeat it. Remove those launch arguments to return to the ordinary inbox.

Run `node --test integrations/1password/*.test.mjs` from the repository root with Node 22 or later. These tests run against simulated extension and OAuth responses. They do not start Chrome or contact a vault.

## Requirements for a live test

- Follow the [1Password quickstart](https://www.1password.dev/agentic-autofill/partners/quickstart) for a Business OAuth client and a separate Individual or Family test account on 1password.com. Use a disposable login on a site you control. The preview does not support .eu accounts.
- Provide an authenticated HTTPS callback, an encrypted secret store per user, and an isolated browser controller. These services are outside the Shedbell app. No client secret belongs in an iOS build, browser script or agent environment.
- Use [1Password for iOS](https://www.1password.dev/agentic-autofill/partners/ios-approval) 8.12.42 or later and the [Nightly extension](https://www.1password.dev/agentic-autofill/partners/fill) 8.12.50.10 or later in a controlled Chromium environment. The adapter checks the Web Store worker URL. It never starts Chrome or enables debugging on a profile.
- Give the controller and daemon the same random `SHEDBELL_BROKER_KEY` through a private launch environment. Generate at least 32 random bytes and encode as base64url. Keep it separate from OAuth credentials. Only the controller talks to loopback port 8641. The iPhone uses the existing owner-only Tailscale connection.

## Connect a user

Use [the OAuth flow](https://www.1password.dev/agentic-autofill/partners/connect) from the backend. Call `beginConnection({ id, secret, redirectUri })` from `oauth.mjs`. Keep the returned closure in the signed-in user's session and send only its `url` to that user. The redirect must exactly match the registered HTTPS URL.

On the callback page, read `code`, `state` and any `error` from the query and `integration_key` from the fragment. Send them as `{ code, state, error, integrationKey }` in a same-origin authenticated POST protected against CSRF. Do not load analytics or log URLs, bodies or CDP traffic. Use no-store and no-referrer. After saving the key, clear the callback URL with `history.replaceState`.

Call the pending attempt's `complete(callback, storedKey)` on the server. Pass an existing key only for that user. Persist the returned connection under its verified path in the user's secret store. A reconnect without a new key requires a matching user ID. Serialize `refreshConnection(client, connection)` and atomically replace both tokens before starting a task. On explicit disconnect, call `disconnect(connection)` with a current access token and delete stored material after success. Follow [1Password's key handling rules](https://www.1password.dev/agentic-autofill/partners/keys-and-tokens) for recovery.

## Request a login

The controller must own the environment and prevent observation or control by the agent, other tabs, extensions, capture tools and live desktop sessions. A process with unrestricted access to the same desktop or debugger cannot provide this guarantee. Ordinary Shedbell MCP and CLI requests remain separate.

```js
import { signIn } from "./login.mjs";

const status = await signIn({
  acquireTab, tabId, origin: "https://accounts.example.com",
  reason: "View this month's orders", brokerKey, signal,
  accessToken: connection.accessToken, integrationKey: connection.integrationKey,
});
```

Derive the numeric Chrome tab ID and expected HTTPS origin from the controller. Use a short, non-sensitive reason. Supply an exclusive `acquireTab(tabId)` that returns a pinned extension service `worker` with `url()` and `evaluate(fn, args)`, and a `release({ quarantine })` method. Keep the tab and its navigation under exclusive control. Start with Agentic Mode off. Bound worker calls at the controller, and retain isolation on lost connections or uncertain completion. With `quarantine: true`, retire the environment without exposing the page to the agent.

Only pass the returned status to the agent. `fill_submitted` means the form was submitted. Check the website separately before reporting sign-in. On `isolated`, stop using the tab. For other outcomes including cancellation, decline, mismatched origins, or an invalid grant, do not automatically retry, reuse a reference or fall back to typing passwords.
