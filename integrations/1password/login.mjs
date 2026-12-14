// Trusted browser controller only. Neither this module nor the worker is an agent tool.
const nightly = "chrome-extension://gejiddohjgogedgjnonbofjigllpkmbf/background/background.js";

async function askPhone(key, request, signal) {
  const response = await fetch("http://127.0.0.1:8641/v1/1password", {
    method: "POST",
    headers: { authorization: "Bearer " + key, "content-type": "application/json" },
    redirect: "error",
    body: JSON.stringify(request),
    signal: AbortSignal.any([signal, AbortSignal.timeout(185_000)]),
  });
  if (!response.ok) return "unavailable";
  return (await response.json()).status;
}

// This function is serialized into the pinned extension worker. Never evaluate on the page.
// Keep tokens in arguments, and never send results or errors to agent tools.
async function inExtension({ action, tabId, origin, reason, connection, ticket, resourcePath }) {
  const api = globalThis.api;
  if (action === "disable") return (await api.agenticMode.v1.disable({ tabId })).success === true;
  if ((await api.initialization.v1.whenSettled()) !== "ready") return { status: "unavailable" };
  const sameTarget = async () => {
    const tab = await chrome.tabs.get(tabId);
    if (!tab.url || tab.pendingUrl || tab.discarded || tab.status !== "complete") return false;
    const url = new URL(tab.url);
    return tab.id === tabId && url.origin === origin && !url.username && !url.password;
  };
  if (!await sameTarget()) return { status: "target_changed" };

  const broker = api.agenticAutofill.v1;
  if (action === "request") {
    const created = await broker.createAccessRequest({
      ...connection,
      requests: {
        version: 2,
        goal: "Sign in for this task",
        entries: [{ type: "login", parameters: { website: origin }, reason }],
      },
    });
    if (created.success !== true) return { status: "unavailable" };
    const { accessRequest: request, appLink } = created.result;
    const [entry] = request.entries;
    if (request.state !== "pending" || request.entries.length !== 1 || entry.type !== "login"
        || !request.id || !entry.id || !request.path || new URL(entry.parameters.website).origin !== origin) {
      return { status: "invalid_request" };
    }
    const refs = new URL(appLink).searchParams.getAll("access_request_reference");
    if (refs.length !== 1 || !refs[0]) return { status: "invalid_request" };
    return {
      status: "pending", path: request.path,
      prompt: {
        site: new URL(origin).hostname, reason, accessRequestId: request.id,
        entryId: entry.id, accessRequestReference: refs[0],
      },
    };
  }

  if (action === "enable") {
    const mode = await api.agenticMode.v1.enable({ tabId });
    return { status: mode.success === true ? "enabled" : "unavailable" };
  }

  if (action === "fill") {
    const fill = await broker.fillCredential({ ...connection, resourcePath, tabId });
    if (fill.success === false) return { status: "fill_failed" };
    if (fill.success !== true || fill.result.status !== "fill_submitted") throw new Error("unknown outcome");
    return { status: "fill_submitted" };
  }

  // The phone's response only triggers verification. A share-sheet activity cannot grant access.
  const decision = await broker.getAccessRequestStatus({
    ...connection, accessRequestUUID: ticket.id,
  });
  if (decision.success !== true || decision.result.state !== "resolved"
      || decision.result.path !== ticket.path + "/status") return { status: "not_approved" };
  const matches = decision.result.resolved.filter(entry => entry.entryId === ticket.entryId);
  if (matches.length !== 1 || typeof matches[0].reference !== "string" || !matches[0].reference.trim()) {
    return { status: "not_approved" };
  }
  return { status: "verified", resourcePath: matches[0].reference };
}

/**
 * acquireTab must suspend all agent access (including capture) and pin a single tab.
 * release({ quarantine: true }) must keep it inaccessible on uncertain completion.
 * The controller supplies an authenticated connection for this user, never a service account.
 */
export async function signIn({
  acquireTab, tabId, origin, reason, accessToken, integrationKey, brokerKey, signal = new AbortController().signal,
}) {
  let lease;
  let mode = false;
  let quarantine = false;
  let status = "unavailable";
  try {
    const url = new URL(origin);
    if (!Number.isSafeInteger(tabId) || tabId < 1 || url.protocol !== "https:" || url.port
        || url.origin !== origin || !url.hostname.includes(".") || typeof reason !== "string"
        || !reason.trim() || reason.length > 100 || /[\p{Cc}\p{Cf}]/u.test(reason)
        || typeof brokerKey !== "string" || brokerKey.length < 32 || !accessToken || !integrationKey) {
      return "invalid_request";
    }
    signal.throwIfAborted();
    lease = await acquireTab(tabId);
    const { worker } = lease;
    if (typeof lease.release !== "function" || worker.url() !== nightly) return "unavailable";
    const run = (action, args) => {
      signal.throwIfAborted();
      return worker.evaluate(inExtension, { action, tabId, origin, ...args });
    };
    const connection = { accessToken, integrationKey };
    const created = await run("request", { reason, connection });
    if (created.status !== "pending") return created.status;
    const phone = await askPhone(brokerKey, created.prompt, signal);
    if (phone !== "resolved") return ["declined", "cancelled"].includes(phone) ? phone : "unavailable";
    const ticket = { id: created.prompt.accessRequestId, entryId: created.prompt.entryId, path: created.path };
    const grant = await run("verify", { ticket, connection });
    if (grant.status !== "verified") return grant.status;
    signal.throwIfAborted();
    mode = true;
    const enabled = await run("enable");
    if (enabled.status !== "enabled") return enabled.status;
    signal.throwIfAborted();
    // Once dispatched, keep the lease until 1Password has removed the values, even on cancellation.
    quarantine = true;
    const outcome = await run("fill", { resourcePath: grant.resourcePath, connection });
    quarantine = false;
    status = outcome.status;
  } catch {
    // CDP exceptions may include arguments. Do not propagate or log them.
    status = signal.aborted ? "cancelled" : "unavailable";
  } finally {
    if (mode) {
      try {
        if (!await lease.worker.evaluate(inExtension, { action: "disable", tabId })) quarantine = true;
      } catch {
        quarantine = true;
      }
    }
    if (lease) {
      try { await lease.release({ quarantine }); } catch { quarantine = true; }
    }
    if (quarantine) return "isolated";
  }
  return status;
}
