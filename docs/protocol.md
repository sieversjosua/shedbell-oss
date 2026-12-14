# Shedbell protocol v1 (core loop)

Contract between `shedbelld` (the shed), the MCP server, and the iOS app. Keep this file authoritative:
change it first, then the code.

## Roles

- **shedbelld**: runs on the shed as `Shedbell.app` (stable signed identity for Screen Recording and
  Accessibility). Holds help requests, streams the target window, injects input, sends pushes.
- **MCP server**: `/Applications/Shedbell.app/Contents/Helpers/shedbell mcp`, started by the agent (stdio).
  Talks to shedbelld over the local API. (`Contents/MacOS/Shedbell` is the menu-bar app, which runs the
  daemon as its child so both share one privacy identity.)
- **iOS app**: lists requests, receives pushes, opens a live session, sends input, resolves requests.

## Local API (127.0.0.1:8641, MCP/CLI only)

| method | path | body / query | response |
|---|---|---|---|
| POST | `/v1/requests` | `{reason, app?, title?, agent?, ask?, login?, silent?}` | `Request` |
| GET | `/v1/requests/{id}/wait` | `?timeout_s=N` (≤ 600) | `Request` (returns early when status ≠ `pending`) |
| POST | `/v1/requests/{id}/cancel` | – | `Request` |

- `reason`: one line for the human, e.g. "GitHub login needed in Chrome".
- `app`: owning application name of the target window, e.g. "Google Chrome".
- `title`: substring of the window title. If both are absent, the frontmost window is used.
- `agent`: free-form label of the caller, e.g. "Claude Code · repo-x".
- `ask`: the agent needs a short answer back (e.g. "the code shown after signing in"); the app shows a
  text field and the answer is returned in `Request.answer`.
- `login` is an optional boolean hint from MCP `request_human` or the CLI flag `--login`.
  It lets the phone show login guidance and an optional Mac shortcut before field selection. It grants no permission
  and supplies no URL. Only the Mac reads the active page.
- `silent`: no push (scripted checks). Window choice: app + title match, else a window that appeared or
  changed title from 90 s before the request on (agents often guess the wrong browser), else the app's
  frontmost window, else the frontmost window. Only windows ≥ 400 × 300 pt count.

## Tailnet API (`<shed tailnet IP>:8640`, HTTP; Tailscale encrypts the transport)

Every request is checked with `tailscale whois <remote ip>`: the caller's `UserProfile.LoginName` must
equal the shed owner's. Others get 403.

| method | path | body | response |
|---|---|---|---|
| GET | `/v1/requests` | – | `[Request]`, newest first, `pending` ones only unless `?all=1` |
| GET | `/v1/requests/{id}` | – | `Request` |
| POST | `/v1/requests/{id}/session` | str0m/browser SDP offer JSON `{type:"offer", sdp}` | SDP answer JSON |
| POST | `/v1/requests/{id}/resolve` | `{note?, answer?}` | `Request` |
| GET | `/v1/requests/{id}/windows` | – | `[{id, app, title}]` windows the session can switch to |
| POST | `/v1/requests/{id}/target` | `{window: id}` or `{screen: true}` | 204; switches the live session, no reconnect |
| POST | `/v1/requests/{id}/decline` | `{note?}` | `Request` |
| POST | `/v1/devices` | `{push_handle?, apns_token?, environment: "development"\|"production", name}` | 204. The app sends both; the shed uses the handle via the relay, or the raw token in direct mode. |
| GET | `/v1/time` | – | epoch ms as text (clock offset estimation) |
| GET | `/v1/requests/{id}/clipboard` | – | `{text}`: the shed's clipboard as plain text (≤ 4 KB, trimmed); 404 if empty, not text, or marked private (`org.nspasteboard.ConcealedType`/`TransientType`, i.e. password managers), or the request is unknown or not pending; 413 if longer than 4 KB. Never logged. |

### Foreground inbox

`GET /v1/requests?all=1` returns the usual array and an `X-Shedbell-Revision` header
(an opaque unsigned decimal integer). Pass that value as `&since=N` to wait up to 15 seconds
for a creation or closure. A mismatched revision returns immediately. Each response includes
the current list and revision, even on timeout. Refreshes without `since` never wait.
An older shed omits the header, so the iPhone falls back to polling every three seconds.

### Request

```json
{
  "id": "r_8f3k2m",
  "status": "pending | resolved | declined | cancelled",
  "reason": "GitHub login needed in Chrome",
  "login": true,
  "app": "Google Chrome",
  "title": "Sign in to GitHub",
  "agent": "Claude Code · repo-x",
  "created_at": 1760430000000,
  "updated_at": 1760430000000,
  "note": null,
  "ask": null,
  "answer": null
}
```

## Session (WebRTC)

- The app creates the offer: one **recvonly H.264 video** m-line and one **data channel labelled `input`**
  (reliable, ordered). Codec: H.264 packetization-mode 1 only.
- On `/session`, shedbelld finds the target window, brings it to the front, starts capture and
  answers. On macOS, the encoder holds the latest surface until WebRTC can send video. The first
  frame is a keyframe even if the window stays still. A new session replaces the previous one.
- Video frame = the target window's content, exactly. Input coordinates are normalized to it.
- Resolving, declining or cancelling the request ends its session (the phone sees the connection close
  and re-fetches the request).
- Errors: 404 unknown request, 409 request not pending, 422 target window not found / capture failed
  (body: plain-text reason).

### Input messages (data channel `input`, JSON text)

```json
{"t": "pointer", "phase": "down" | "move" | "up", "x": 0.42, "y": 0.17, "button": "left" | "right"}
{"t": "scroll", "x": 0.5, "y": 0.5, "dx": 0, "dy": -0.15}
{"t": "text", "s": "hello@example.com"}
{"t": "paste", "s": "3DBC-83A8"}
{"t": "fill", "s": "<saved password>", "field": "password" | "text"}
{"t": "login", "user": "me@example.com", "s": "<saved password>", "target": {"site": "accounts.example.com", "window": 42}}
{"t": "onepassword", "target": {"site": "accounts.example.com", "window": 42}}
{"t": "key", "k": "enter" | "backspace" | "tab" | "escape" | "left" | "right" | "up" | "down" | "a" | "c", "mods": ["cmd", "shift", "alt", "ctrl"]}
```

Shed → phone (data channel `input`, JSON text):

```json
{"t": "clipboard", "len": 46}
{"t": "focus", "field": "password" | "text" | null, "site": "account.mirakl.net" | null}
{"t": "notice", "text": "Not typed: the field with focus on your Mac isn't a password field. …"}
{"t": "filled", "password": true | false}
```

- For a verified Chrome or Safari window on Mac, `focus` includes
  `"loginTarget": {"site":"accounts.example.com","window":42}` even without a Mac vault.
  When the phone uses iOS AutoFill it echoes this as `target` in `login`. A nonempty
  `user` requires a text field. An empty `user` sends only the password and requires a
  secure field. The Mac checks the last offered target and the live field, foreground
  window and HTTPS host before typing. It verifies the destination again after Tab.
  Without a match, it skips the fill. The phone discards pending selections on focus
  changes or disconnect. Older hosts and non-browser fields may omit the target and
  use the original field-only checks.
- A Mac can include `"onePassword": {"site":"accounts.example.com","window":42}` in
  `focus` for a supported HTTPS browser window with 1Password running. Missing or null
  removes the offer. The iPhone displays the full host and authenticates the user locally
  before returning that target in `onepassword`. The Mac checks the current window and site
  again before invoking the Universal Autofill shortcut. A mismatch produces a `notice`.
  The shortcut can submit a form. It gives no confirmation of a successful sign-in.
  The user checks the result and taps Done. This path carries no password or code.
- `focus`: the kind of field with keyboard focus in the target's app and the host of its web page
  (Accessibility: `AXFocusedUIElement`, subrole `AXSecureTextField` = password; the nearest `AXWebArea`'s
  `AXURL`). Polled every 300 ms, sent when it changes and when the channel opens. The app labels its
  login button with the site, and puts its inline AutoFill fields at that site's address so a password manager
  can match it (`SiteFormSheet`; never loaded from the network). A text field soon after a password
  went in on the same site offers "Enter code", sent as `paste`.
- `fill` types a saved login like `text`, but only if the focused field is of kind `field` (checked right
  before typing); otherwise nothing is typed and the shed sends a `notice`. A password never lands in a
  visible field. Sheds that don't send `focus` get plain `text` from the app instead.
- `login` types a whole saved login: into a focused password field the password; into a focused text
  field the username, then Tab, then the password if a password field has focus within 600 ms. The shed
  answers `filled` (`password: false`: a two-step login, the app keeps the password for the next page
  and offers "Type password" there). Nothing focused: a `notice`, nothing typed.
- `focus` reports a lost focus only after 1.2 s, and keeps the last field while a popup is over the
  window: clicking into a field and the dropdowns it opens (autofill lists, password-manager prompts)
  take Accessibility focus for a moment. With the whole screen shown, it follows the app in front.

### Popups (macOS sheds)

A window session captures the bare window. While a popup is up (checked every 120 ms, kept 2 s after it
closes), the session shows that region of the screen instead, whichever process owns the popup: menus,
autofill lists, password prompts, system sign-in dialogs. A popup is a window in front of the target that
overlaps it; windows that float there all along (taken at session start), the menu bar, and normal
windows covering most of the target don't count. The switch updates the running stream, without a new
encoder, a keyframe or raising any window, since a raise would close the popup. If a popup sticks out of
the window, the video grows to include it (a new capture; the phone follows from the next keyframe) and
input coordinates map to the region shown.

- Sent when the shed's clipboard changes to text during a session (polled every 300 ms on its own thread,
  off the media loop). Carries only the length (characters), never the content; the app shows "Use copied
  text" and fetches `/clipboard` on tap. Not sent for Shedbell's own writes (`paste` and its restore), for
  private entries, or for text over 4 KB.
- In the receive core (`shedbell_rx.h`) such messages arrive as state `SB_STATE_MESSAGE` with the JSON as `detail`.

- `x`, `y` ∈ [0, 1], origin top-left of the video frame.
- `scroll` `dx`/`dy` are fractions of the frame's width/height (a full-height swipe is `dy: 1`), so they
  don't depend on the stream resolution. Positive `dy` scrolls content down (like a trackpad swipe up).
- `mods` is optional (default none). Letter keys exist for shortcuts: `c` + `cmd` copies on the shed
  (the clipboard watcher then offers the text to the phone), `a` + `cmd` selects all.
- `text` (and `fill`) is typed one key event per character. `paste` puts `s` on the shed's clipboard and presses
  ⌘V (the shed's previous clipboard is restored shortly after); use it for pasted content, which
  fields like split one-time-code inputs only accept as a paste.
- A click is `down` then `up` at the same position. `button` is optional (default `left`). The shed
  counts presses within 400 ms and 6 pt as double/triple clicks, so the app just sends two clicks.
- The video does not include the mouse cursor; the app draws it locally at the position it last sent
  (trackpad mode: the app moves a virtual cursor and sends absolute `move`s).

## Push (APNs)

```json
{
  "aps": {
    "alert": {"title": "Shedbell", "body": "An agent needs you"},
    "sound": "default",
    "interruption-level": "time-sensitive",
    "thread-id": "shedbell"
  },
  "request_id": "r_8f3k2m"
}
```

The payload carries no request details (they would pass through Apple). The app fetches the request over
the tailnet after the tap. A Notification Service Extension can enrich the alert later.

### Push relay (`https://push.shedbell.com`)

Sheds must not hold the app's APNs key, so pushes go through a small stateless relay (Cloudflare Worker,
`services/relay`, open source and self-hostable). The relay holds the APNs key and a 256-bit
`HANDLE_KEY`; it stores nothing.

| method | path | body | response |
|---|---|---|---|
| POST | `/v1/handles` | `{apns_token, environment}` | `{push_handle}` = base64url(AES-256-GCM(HANDLE_KEY, `{apns_token, environment}`)), random 96-bit nonce prefixed |
| POST | `/v1/push` | `{push_handle, request_id}` | 204, or 410 when APNs says the token is gone (the shed then drops the device), 429 when rate-limited (`Retry-After`), 400 for malformed input or a handle this relay didn't issue, 502 when APNs fails otherwise |

- The **app** calls `/v1/handles` after registering for pushes. It registers the token and, when available,
  the handle with the shed. Relay mode sends only the handle and request ID to `/v1/push`.
  Direct mode uses the token.
- The relay builds the payload itself; the shed sends nothing but the handle and request id
  (`request_id` must match `^r_[0-9a-z]{1,32}$`).
- Rate limits: 20 pushes per phone (all handles of one APNs token) per 10 minutes, 120 pushes per client
  IP (IPv6: per /64) per 10 minutes, 60 `/v1/handles` calls per client IP per 10 minutes.
- "Token gone" (410) = APNs 410, or reason `BadDeviceToken`, `DeviceTokenNotForTopic`, `ExpiredToken`.
- Shed config: `~/.shedbell/push.json` `{"relay": "https://push.shedbell.com"}` (default). A shed with
  `~/.shedbell/apns.json` keeps pushing directly (developer and self-hosting mode).

## Pairing (QR)

The Mac app shows a QR code with

```
shedbell://pair?v=1&host=<MagicDNS name>&ip=<tailnet IPv4>&name=<shed display name>&owner=<login name>
```

- No secret: authorization stays Tailscale identity (the phone must be logged in as `owner`). The app
  scans it (camera or the system camera via the `shedbell://` URL), tries `host` then `ip` on port 8640,
  and shows a clear error if the phone is on another tailnet account or Tailscale is off.
- Parsing: `v` defaults to 1; a higher `v` asks the user to update the app. At least one of `host` / `ip` is
  required; `ip` must be IPv4 (the receive core is IPv4-only). `name` and `owner` are optional (display only).
  Unknown parameters are ignored, so later versions can add fields.
- Typing the address by hand stays available as a fallback.

## Shed status (local API, for the Mac app)

| method | path | response |
|---|---|---|
| GET | `/v1/status` | `{version, tailscale: {ok, ip, host, owner, error?}, permissions: {screen_recording, accessibility}, push: {mode: "relay"\|"direct"\|"off", devices}, pending, session_active, stay_awake: {while_agents, agents_working}}` |
| GET | `/v1/pairing` | `{url}`: the pairing URL above |
| GET | `/v1/requests` | `[Request]`, pending only (`?all=1` for history); same shape as on the tailnet |

- `/v1/status` always answers, also while Tailscale is down (`tailscale.ok: false` + `error`); `/v1/pairing`
  returns 503 with the reason until the shed has a tailnet address.
- `permissions` are what macOS grants the daemon's responsible process (Shedbell.app).

## 1Password approvals

A [trusted browser controller](../integrations/1password/README.md) opens a dedicated request
with `POST /v1/1password` on loopback. The daemon requires a bearer token matching
`SHEDBELL_BROKER_KEY` (minimum 32 characters), rejects browser Origin headers and disables
the endpoint without a key. The JSON body contains `site` (ASCII hostname), `reason`,
`accessRequestId`, `entryId` and `accessRequestReference`. The connection waits for at most
180 seconds and returns `{"status":"resolved"}`, `declined` or `cancelled`.

The push carries only an ID beginning with `r_op`. The list shows the site. No approval
payload is journaled or returned by the generic list, fetch or wait routes. A pending
approval cannot open a video session, read the clipboard or use the generic resolve action.

On the owner-only tailnet API, `GET /v1/requests/{id}/1password` returns the pending payload
with `Cache-Control: no-store`. After matching the iOS extension result, the phone posts
`{"accessRequestId":"…"}` to that same route. Success returns 204. A stale, mismatched or
replayed response returns 410. Decline and cancellation use the normal routes.
A resolved request acknowledges the phone response only. The controller independently
verifies the matching grant with 1Password before attempting a fill.

## MCP tools

- `request_human({reason, app?, title?, ask?, login?, wait_seconds?})` → creates a request, waits up to `wait_seconds`
  (default 300, max 600), returns `{id, status, note, answer}`. While still `pending`, the text tells the agent to
  call `wait_for_human`.
- Guidance in the tool descriptions and results (lessons from the 2026-10-15 Claude Code test):
  - Set `ask` only when the flow will visibly show a code the agent must type back, and phrase it with what to do
    if none appears ("… leave empty if no code appears"). Flows that finish via redirect or localhost callback
    need no `ask`.
  - The answer is free text from a person and may be a note rather than a code. Before using it, the agent checks
    that it looks right and that the blocked process is still waiting; after any outcome it verifies the result
    itself (e.g. the CLI's auth status). Resolved without an answer to an `ask` → "probably finished without a code".
  - CLIs that store credentials in the macOS keychain must run in the GUI session, not over SSH.
- `wait_for_human({id, wait_seconds?})` → waits again, same result shape.
- `cancel_human_request({id})`.

## Agent hooks (Claude Code)

`shedbell hook claude` reads a Claude Code hook event on stdin. Wired in `~/.claude/settings.json`:
`Notification` (matcher `permission_prompt|idle_prompt|elicitation_dialog|elicitation_url_dialog|agent_needs_input`)
creates a request for the session's terminal app (first `.app` ancestor process) with the cwd's name as
title hint; `UserPromptSubmit`, `PostToolUse`, `Stop` and `SessionEnd` cancel that session's pending
request (state in `~/.shedbell/hooks/<session>`). Idle prompts ring only with `hook_idle=1`; nothing rings
while the Mac had input in the last 120 s unless `hook_when_active=1` (`~/.shedbell/flags`). The hook
never prints and gives up after 3 s.

## Stay reachable while agents work

Opt-in flag `stay_awake_while_agents=1` in `~/.shedbell/flags` (Mac app toggle). Every 30 s the daemon checks
whether Claude Code (`~/.claude/projects/*/*.jsonl`) or Codex (`~/.codex/sessions/<today|yesterday>/*.jsonl`)
wrote a transcript in the last 10 minutes; if so it holds a `PreventUserIdleDisplaySleep` assertion, so the
Mac doesn't sleep into the lock screen before an agent needs the human. Pending requests always hold it.
