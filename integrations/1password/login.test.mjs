import test from "node:test";
import assert from "node:assert/strict";
import { runInNewContext } from "node:vm";
import { signIn } from "./login.mjs";

const origin = "https://accounts.example.com";
const path = "accounts/acct/credential-broker-access-requests/req";
const pinned = "chrome-extension://gejiddohjgogedgjnonbofjigllpkmbf/background/background.js";

function fixture(t, options = {}) {
  const calls = [];
  const tab = { id: 8, url: origin + "/login?private=1", status: "complete" };
  const entry = { id: "asked", type: "login", parameters: { website: origin } };
  const grants = [{ reference: "extra" }, { entryId: "asked", reference: "matching" }];
  const capture = {};
  const api = {
    initialization: { v1: { whenSettled: async () => "ready" } },
    agenticMode: { v1: {
      enable(args) { calls.push("enable"); return { success: args.tabId === tab.id }; },
      disable(args) { calls.push("disable"); return { success: !options.disableFails && args.tabId === tab.id }; },
    } },
    agenticAutofill: { v1: {
      createAccessRequest(args) {
        calls.push("create");
        capture.created = args;
        const accessRequest = { id: "req", path, state: "pending", entries: [entry] };
        const appLink = "onepassword://grant-brokered-access?access_request_reference=opaque%2B%2F%3D";
        return { success: true, result: { accessRequest, appLink } };
      },
      getAccessRequestStatus(args) {
        calls.push("verify");
        options.duringVerification?.();
        if (options.navigate) tab.url = "https://other.example.com/login";
        return { success: args.accessRequestUUID === "req",
          result: { path: path + "/status", state: "resolved", resolved: grants, ...options.decision } };
      },
      fillCredential(args) {
        calls.push("fill");
        capture.fill = args;
        if (options.workerLost) throw new Error("sensitive worker exception");
        return { success: true, result: { status: options.result ?? "fill_submitted" } };
      },
    } },
  };
  const worker = {
    url: () => options.worker ?? pinned,
    evaluate(fn, args) {
      // No closures or page globals, like a serialized worker evaluation.
      return runInNewContext("(" + fn.toString() + ")", { URL, api, chrome: { tabs: { get: () => tab } } })(args);
    },
  };
  t.mock.method(globalThis, "fetch", async (url, init) => {
    calls.push("phone");
    capture.url = url;
    capture.prompt = JSON.parse(init.body);
    capture.redirect = init.redirect;
    return Response.json({ status: options.phone ?? "resolved" });
  });
  const run = (overrides = {}) => signIn({
    origin, tabId: tab.id, reason: "View order history", brokerKey: "x".repeat(32),
    accessToken: "short-lived", integrationKey: "integration",
    async acquireTab(id) {
      calls.push("lock-" + id);
      return { worker, release: ({ quarantine }) => calls.push(quarantine ? "isolate" : "release") };
    },
    ...overrides,
  });
  return { calls, capture, run };
}

test("one request, unprivileged phone payload, authoritative verification, one fill", async t => {
  const { calls, capture, run } = fixture(t);
  assert.equal(await run(), "fill_submitted");
  assert.deepEqual(calls, ["lock-8", "create", "phone", "verify", "enable", "fill", "disable", "release"]);
  assert.equal(capture.url, "http://127.0.0.1:8641/v1/1password");
  assert.equal(capture.redirect, "error");
  assert.deepEqual(capture.prompt, {
    site: "accounts.example.com", reason: "View order history", accessRequestId: "req",
    entryId: "asked", accessRequestReference: "opaque+/=",
  });
  assert.equal(capture.created.requests.entries[0].parameters.website, origin);
  assert.equal(capture.fill.resourcePath, "matching");
  assert.equal(capture.fill.tabId, 8);
});

for (const [name, options, expected] of [
  ["cancel", { phone: "cancelled" }, "cancelled"],
  ["decline", { phone: "declined" }, "declined"],
  ["different worker", { worker: "https://accounts.example.com/" }, "unavailable"],
  ["denied despite acknowledgement", { decision: { state: "denied" } }, "not_approved"],
  ["pending", { decision: { state: "pending" } }, "not_approved"],
  ["replayed response", { decision: { path: "other/status" } }, "not_approved"],
  ["wrong entry", { decision: { resolved: [{ entryId: "other", reference: "ref" }] } }, "not_approved"],
  ["ambiguous", { decision: { resolved: Array(2).fill({ entryId: "asked", reference: "ref" }) } }, "not_approved"],
  ["navigation during verification", { navigate: true }, "target_changed"],
]) {
  test(name, async t => {
    const { run, calls } = fixture(t, options);
    assert.equal(await run(), expected);
    assert.ok(!calls.includes("fill"));
    assert.equal(calls.at(-1), "release");
    if (options.worker) assert.ok(!calls.includes("create"));
    if (options.phone) assert.ok(!calls.includes("verify"));
  });
}

test("reject ambiguous targets before requesting access", async t => {
  const { run, calls } = fixture(t);
  for (const origin of ["http://example.org", "https://example.org/path", "https://user@example.org", "https://example.org:444"]) {
    assert.equal(await run({ origin }), "invalid_request");
  }
  assert.deepEqual(calls, []);
});

for (const options of [{ workerLost: true }, { disableFails: true }, { result: "unknown" }]) {
  test("keep tab isolated on " + Object.keys(options)[0], async t => {
    const { run, calls } = fixture(t, options);
    assert.equal(await run(), "isolated");
    assert.deepEqual(calls.slice(-3), ["fill", "disable", "isolate"]);
    assert.equal(calls.filter(c => c === "fill").length, 1);
  });
}

test("cancellation during status verification prevents dispatch", async t => {
  const controller = new AbortController();
  const { run, calls } = fixture(t, { duringVerification: () => controller.abort() });
  assert.equal(await run({ signal: controller.signal }), "cancelled");
  assert.deepEqual(calls, ["lock-8", "create", "phone", "verify", "release"]);
});
