import test from "node:test";
import assert from "node:assert/strict";
import { createHash } from "node:crypto";
import { beginConnection, refreshConnection, disconnect } from "./oauth.mjs";

const client = { id: "partner", secret: "fixture", redirectUri: "https://partner.example.com/callback" };
const path = "//api.1password.com/oauth-clients/partner/accounts/account/users/user";
const integrationKey = "ops_" + Buffer.from(JSON.stringify({
  typ: "oauth_integration_key", ver: 1, key: "a".repeat(64), path,
})).toString("base64url");
const response = { access_token: "access", refresh_token: "next", user_id: "user", expires_in: 900 };

test("server-side PKCE, state and one-use consent", async t => {
  const request = t.mock.method(globalThis, "fetch", async () => Response.json(response));
  const { url, complete } = beginConnection(client);
  const query = new URL(url).searchParams;
  assert.ok(url.includes("%20"));
  assert.equal(query.get("code_challenge_method"), "S256");
  await assert.rejects(complete({ state: "other" }), /invalid_state/);
  assert.equal(request.mock.callCount(), 0);
  const callback = { state: query.get("state"), code: "authorization", integrationKey };
  const connection = await complete(callback);
  await assert.rejects(complete(callback), /invalid_state/);
  assert.equal(connection.path, path);
  assert.equal(await refreshConnection(client, connection), connection);
  assert.equal(request.mock.callCount(), 1);
  const [endpoint, init] = request.mock.calls[0].arguments;
  assert.equal(endpoint, "https://api.1password.com/v1/oauth/token");
  assert.equal(init.redirect, "error");
  assert.ok(init.headers.authorization.startsWith("Basic "));
  assert.equal(init.body.has("client_secret"), false);
  assert.equal(init.body.has("client_id"), false);
  assert.equal(createHash("sha256").update(init.body.get("code_verifier")).digest("base64url"), query.get("code_challenge"));
});

test("reconnection never mixes people or clients", async t => {
  const request = t.mock.method(globalThis, "fetch", async () => Response.json({ ...response, user_id: "other" }));
  const { url, complete } = beginConnection(client);
  const state = new URL(url).searchParams.get("state");
  await assert.rejects(complete({ state, code: "code" }, integrationKey), /invalid_connection/);
  assert.equal(request.mock.callCount(), 1);
  const second = beginConnection({ ...client, id: "different" });
  await assert.rejects(second.complete({ state: new URL(second.url).searchParams.get("state"), code: "code", integrationKey }), /invalid_integration_key/);
  assert.equal(request.mock.callCount(), 1);
});

test("rotated tokens replace both values and disconnect requires success", async t => {
  const request = t.mock.method(globalThis, "fetch", async () => Response.json(response));
  const connected = await refreshConnection(client, { expiresAt: 0, path, integrationKey, refreshToken: "old" });
  assert.equal(connected.accessToken, "access");
  assert.equal(connected.refreshToken, "next");
  assert.equal(request.mock.calls[0].arguments[1].body.get("refresh_token"), "old");
  request.mock.mockImplementationOnce(async () => new Response(null, { status: 403 }));
  await assert.rejects(disconnect(connected), /disconnect_failed/);
  await disconnect(connected);
  assert.equal(request.mock.calls[2].arguments[0], "https://api.1password.com/v1alpha1/oauth-integrations/self:revoke");
});
