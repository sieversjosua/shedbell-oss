// Backend only. Give each authenticated user a separate, serialized secret-store transaction.
import { createHash, randomBytes } from "node:crypto";

const scope = "brokered-credentials:request-access brokered-credentials:read";
const api = "https://api.1password.com";
const required = value => typeof value === "string" && value.length > 0;

function identity(clientId, key) {
  try {
    if (!key.startsWith("ops_")) throw new Error();
    const data = JSON.parse(Buffer.from(key.slice(4), "base64url").toString("utf8"));
    const match = /^\/\/api\.1password\.com\/oauth-clients\/([^/]+)\/accounts\/([^/]+)\/users\/([^/]+)$/.exec(data.path);
    if (data.ver === 1 && data.typ === "oauth_integration_key" && /^[a-f0-9]{64}$/i.test(data.key)
        && match && match[1] === clientId) return { path: data.path, user: match[3] };
  } catch { /* Never include the fragment in an error. */ }
  throw new Error("invalid_integration_key");
}

async function tokens(client, fields, integrationKey, reused) {
  const { path, user } = identity(client.id, integrationKey);
  const basic = Buffer.from(client.id + ":" + client.secret).toString("base64");
  const response = await fetch(api + "/v1/oauth/token", {
    method: "POST", redirect: "error", signal: AbortSignal.timeout(15_000),
    headers: { authorization: "Basic " + basic },
    body: new URLSearchParams(fields),
  });
  const result = await response.json().catch(() => ({}));
  if (!response.ok) throw new Error(result.error === "invalid_grant" ? "reconnect" : "exchange_failed");
  if (!required(result.access_token) || !required(result.refresh_token)
      || !Number.isSafeInteger(result.expires_in) || result.expires_in <= 0
      || (result.user_id && result.user_id !== user) || (reused && !result.user_id)) {
    throw new Error("invalid_connection");
  }
  return {
    path, integrationKey, accessToken: result.access_token, refreshToken: result.refresh_token,
    expiresAt: Date.now() + result.expires_in * 1000,
  };
}

// Keep complete() server-side, bound to one signed-in browser session. Only send url to the user.
export function beginConnection(client) {
  const redirect = new URL(client.redirectUri);
  if (!required(client.id) || !required(client.secret) || redirect.protocol !== "https:" || redirect.hash
      || redirect.username || redirect.password || ["localhost", "127.0.0.1", "[::1]"].includes(redirect.hostname)) {
    throw new Error("invalid_client");
  }
  const state = randomBytes(32).toString("base64url");
  const verifier = randomBytes(48).toString("base64url");
  const query = new URLSearchParams({
    response_type: "code", client_id: client.id, redirect_uri: client.redirectUri, scope, state,
    code_challenge_method: "S256", code_challenge: createHash("sha256").update(verifier).digest("base64url"),
  });
  const expiresAt = Date.now() + 600_000;
  let consumed = false;
  return {
    url: "https://my.1password.com/oauth/authorize?" + query.toString().replaceAll("+", "%20"),
    async complete(callback, storedKey) {
      if (consumed || Date.now() >= expiresAt || callback.state !== state) throw new Error("invalid_state");
      consumed = true;
      if (callback.error || !required(callback.code)) throw new Error("not_connected");
      const key = callback.integrationKey ?? storedKey;
      if (!key) throw new Error("missing_integration_key");
      return tokens(client, {
        grant_type: "authorization_code", code: callback.code, code_verifier: verifier, redirect_uri: client.redirectUri,
      }, key, callback.integrationKey == null);
    },
  };
}

// Call under the same per-user lock as the atomic replacement of both rotated tokens.
export async function refreshConnection(client, connection) {
  if (connection.expiresAt > Date.now() + 210_000) return connection;
  if (identity(client.id, connection.integrationKey).path !== connection.path) throw new Error("invalid_connection");
  return tokens(client, {
    grant_type: "refresh_token", refresh_token: connection.refreshToken, scope,
  }, connection.integrationKey, false);
}

// Only on explicit Disconnect. This revokes all grants for the connection.
export async function disconnect({ accessToken }) {
  const response = await fetch(api + "/v1alpha1/oauth-integrations/self:revoke", {
    method: "POST", redirect: "error", signal: AbortSignal.timeout(15_000),
    headers: { authorization: "Bearer " + accessToken, "content-type": "application/json" }, body: "{}",
  });
  if (response.status !== 200) throw new Error("disconnect_failed");
}
