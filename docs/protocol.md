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
| POST | `/v1/requests` | `{reason, app?, title?, agent?, ask?, login?, expires_in_s?, silent?}` | `Request` |
| GET | `/v1/requests` | – | `[Request]`, pending agent requests, newest first (`shedbell list`) |
| GET | `/v1/requests/{id}/wait` | `?timeout_s=N` (≤ 600) | `Request` (returns early when status ≠ `pending`) |
| POST | `/v1/requests/{id}/cancel` | – | `Request` |
| POST | `/v1/lan/reset` | – | `{sid}`: `shedbell lan reset` (see Local network API) |

- `reason`: one line for the human, e.g. "GitHub login needed in Chrome".
- `app`: owning application name of the target window, e.g. "Google Chrome".
- `title`: substring of the window title. If both are absent, the frontmost window is used.
- `agent`: free-form label of the caller, e.g. "Claude Code · repo-x".
- `ask`: the agent needs a short answer back (e.g. "the code shown after signing in"); the app shows a
  text field and the answer is returned in `Request.answer`.
- `login` is an optional boolean hint from MCP `request_human` or the CLI flag `--login`.
  It lets the phone show login guidance and an optional Mac shortcut before field selection. It grants no permission
  and supplies no URL. Only the Mac reads the active page.
- `expires_in_s`: see "How requests end" below.
- `silent`: no push (scripted checks). Window choice: app + title match, else a window that appeared or
  changed title from 90 s before the request on (agents often guess the wrong browser), else the app's
  frontmost window, else the frontmost window. Only windows ≥ 400 × 300 pt count.

## Tailnet API (`<shed tailnet IP>:8640`, HTTP; Tailscale encrypts the transport)

Every request is checked with `tailscale whois <remote ip>`: the caller's `UserProfile.LoginName` must
equal the shed owner's. Others get 403. The shed remembers a login for 5 minutes. When `whois` fails or
names nobody (Tailscale is restarting), the caller gets 403 too. A request a second later asks again;
if lookups keep failing, the pause grows to three seconds.

| method | path | body | response |
|---|---|---|---|
| GET | `/v1/requests` | – | `[Request]` of kind `agent`, newest first: the `pending` ones, with `?all=1` also the 20 closed most recently (all the apps show) |
| GET | `/v1/changes?after=` | – | `{version}`: long poll for inboxes. Answers once a request was created or closed since version `after`, else after 25 s; at once without `after`. Then fetch `/v1/requests`. |
| POST | `/v1/remote` | `{app?, title?, device?}` | `Request` of kind `remote` (see "Remote sessions") |
| GET | `/v1/requests/{id}` | – | `Request` |
| POST | `/v1/requests/{id}/session?w=&h=&density=` | str0m/browser SDP offer JSON `{type:"offer", sdp}`. Optional query parameters `w` and `h` give the preferred window size in logical points, and `density` the pixels of the phone's display per such point, which the video should match. Linux shapes the window on connection. Sheds without resizing ignore them. | SDP answer JSON |
| POST | `/v1/requests/{id}/resolve` | `{note?, answer?}` | `Request` |
| GET | `/v1/requests/{id}/windows` | – | `[{id, app, title}]` windows the session can switch to |
| POST | `/v1/requests/{id}/target` | `{window: id}` or `{screen: true}` | 204; switches the live session, no reconnect |
| POST | `/v1/requests/{id}/decline` | `{note?}` | `Request` |
| POST | `/v1/devices` | `{push_handle?, apns_token?, environment: "development"\|"production", name}` | 204. The app sends both; the shed uses the handle via the relay, or the raw token in direct mode. |
| GET | `/v1/time` | – | epoch ms as text (clock offset estimation) |
| GET | `/v1/requests/{id}/clipboard` | – | `{text}`: the shed's clipboard as plain text (≤ 256 KB, trimmed); 404 if empty, not text, or marked private (`org.nspasteboard.ConcealedType`/`TransientType`, on Linux `x-kde-passwordManagerHint`, i.e. password managers), or the request is unknown or not pending; 413 if longer than 256 KB. Never logged. |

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
  "kind": "agent | remote",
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

`kind` is `agent` when absent (journals and sheds from before remote sessions).

Optional fields, left out when unset: `expires_in_s` and `waited_at` (ms, when an agent last started waiting) and
`expired` (see below).

### How requests end

The human finishes it (`resolved`, `declined`) or the agent withdraws it (`cancelled`: `cancel_human_request`,
`shedbell cancel`). Agents also crash, finish or find another way without withdrawing, so a request ends by itself:

- 12 hours after an agent last called `/wait` (or after it was created). Every wait renews this.
- With `expires_in_s` (60 to 259200) that long after it was created, whether or not anyone waits: a code that is
  valid for 15 minutes doesn't live longer because an agent waits for it.
- Never while a phone has a session on it, nor within 10 minutes after one was opened.

It then becomes `cancelled` with `expired: true` and a `note` for apps that don't know the field. This also applies
to what ran out while the daemon was down. Remote sessions and 1Password approvals have their own, shorter ends.
However a request ends, its notification goes away on every device: the shed sends the iPhones a take-back
(see "Push (APNs)"), and they also clean up whenever they refresh the inbox. The Mac app follows the inbox.

### Remote sessions

The owner connects to a shed without an agent asking. `POST /v1/remote` creates a silent request
(no push) of kind `remote` with reason "Remote session", `app` defaulting to `"Screen"` (the whole
screen) and `agent` set to `device`. The phone then opens it like any other request: `/session`,
`/windows`, `/target`, `/clipboard` all work.

- One remote session per shed: creating one cancels any other pending remote request.
- No agent waits for it, so the phone ends it with `/resolve` when the human leaves. A remote request
  with no connected phone for 2 minutes is cancelled by the shed.
- Remote requests never appear in `GET /v1/requests` or in `/v1/status` `pending`, so older apps never
  list them as agents waiting. They do keep the display awake while pending.
- Sheds without remote sessions answer 404 (or 405): the app says to update Shedbell on that Mac.

## Session (WebRTC)

- The app creates the offer: one **recvonly H.264 video** m-line and one **data channel labelled `input`**
  (reliable, ordered). Codec: H.264 packetization-mode 1 only.
- The offer carries `a=sctp-init` (SNAP). A shed that answers with its own skips SCTP's handshake, so input
  works two round trips sooner. Without it in the answer, both do the usual handshake.
- On `/session`, shedbelld finds the target window, brings it to the front, starts capture and
  answers. On macOS, the encoder holds the latest surface until WebRTC can send video. The first
  frame is a keyframe even if the window stays still. A new session replaces the previous one.
- While the session connects, the app also asks for the request (`GET /v1/requests/{id}`), because a healthy
  shed may take many seconds to answer `/session`. If nothing answers for 7 s, the app says why, starts no
  further sessions, and keeps asking: every 1 to 3 s for a minute, then every 10 s, and at once when the
  iPhone's network changes or the human returns to the app. Any answer counts. Then it opens the session.
- Video frame = the target window's content, exactly. Input coordinates are normalized to it.
- Resolving, declining or cancelling the request ends its session: the shed sends `ended` with reason
  `closed`, closes the connection, and the phone re-fetches the request.
- A viewer whose session was replaced (another device opened one on this shed, or a newer remote session
  cancelled its request) gets `ended` with reason `replaced`. It must not reconnect on its own, or two
  devices take the stream from each other forever; it says "Opened on another device" and offers a
  manual Reconnect.
- Until the channels are open, both ends send STUN requests and DTLS packets (which carry SCTP) again after
  30 and 120 ms, for at most 10 s. A lost one would otherwise be repeated only after 1 s (DTLS) or 3 s (SCTP),
  with a picture on screen that takes no input. Video is not doubled. The other end drops what it already has,
  so either side can do this alone. The shed takes the channels as open once it has heard something on one.
- Video or a `tick` arrives every 30 ms, so a viewer takes silence as news: after 1.2 s it stops showing
  the picture as live, after 5 s it connects anew.
- A `tick` from the shed is the RTP timestamp of the last frame it sent (4 bytes, big-endian), or a single 0
  before the first one and from older sheds. A viewer that never got that frame asks for a keyframe: on a
  still page nothing else tells it that the last change was lost.
- Viewers reconnect quietly after other drops (network, a shed-side capture failure), a few times with
  backoff. The retry budget only refills after the stream stayed up for 25 s, so a session that fails
  right after connecting ends in the Reconnect card instead of looping.
- The phone opens the data channel `tick`, and once something arrives on it the shed opens a second one
  of that name with one retransmit. Both sides send on the one that opened last. Without retransmits the
  SCTP library gives up every tick as soon as it is sent, and with a round trip of 30 ms or more the
  notices about that and their acknowledgements never end.
- Linux sheds float the target window in that shape for the session (640 × 860 pt without `w`/`h`, `phone_shape=0` in `~/.shedbell/flags` turns it off) and put it back when the last session ends. Browsers are told they are fullscreen meanwhile, so they hide their tabs and toolbar (`hide_browser_bars=0` turns that off).
- Linux sheds focus a page's login field by themselves when nothing has focus, up to six times per page: the username before a password field, else the password field, else a lone field labelled like a login.
- Errors: 404 unknown request, 409 request not pending, 422 target window not found / capture failed
  (body: plain-text reason). The shed logs the kind of reason, never the text.
- While the shed's screen is locked, `/session` answers 422, and a pending request carries `screen_locked: true` in
  `GET /v1/requests/{id}` and `/wait` (left out otherwise, and by older sheds). It is the state at that moment and
  never journaled. Not in lists or pushes, and never for 1Password and sudo approvals, which need no window. The
  iPhone app then keeps its card up, asks for the request every 2 s while it is in the foreground, and opens the
  session once the field is gone.

### Express opening (tailnet only)

The way above takes an HTTP request, ICE, DTLS and SCTP: six round trips until the picture, seven until input.
With one UDP packet each way it is one. The app tries this when the shed's last answers on the tailnet API
carried `Shedbell-Express: 1`, and uses `/session` when nothing answers within 1.5 s, with `&instead=<key>` so
that a late `hello` doesn't take the stream from that session. If `/session` then answers within 2 s, the path was
fine and something blocks UDP: the app doesn't try again for 10 minutes, then 1 hour, 6 hours and a day. Code: `crates/shedbell-rx/src/express.rs`, used by both ends.

Each packet is `SBX1` and JSON, at most 1200 bytes. To UDP port 8640 of the shed's tailnet address the phone
sends, from the socket the session will use:

`{"t":"hello","req":"r_…","key":"<32 random bytes, hex>","init":"<SCTP INIT, hex>","w":402,"h":700,"density":3,"app":"<build>"}`

again after 30, 90, 200, 400, 700 and 1000 ms until something answers. `w`, `h` and `density` are optional, as on
`/session`. The shed checks the sender like every tailnet caller (strangers get no answer), takes each `key`
once, and answers a repeated packet with what it said last:

- `{"t":"welcome","port":51234,"salt":"<16 random bytes, hex>","init":"<SCTP INIT, hex>"}`, at once: the session
  comes from this UDP port. Again every 300 ms while the window and the encoder are made ready.
- `{"t":"refused","status":422,"text":"…"}`: statuses and texts as on `/session`, also after a `welcome`.

Then both ends have a WebRTC connection that is already open, and the shed sends the picture at once:

- Secret: SHA-256 over `shedbell express 1\0session\0`, the phone's key and the shed's salt. Everything below
  comes from the secret in the same way, each with a label of its own.
- ICE: credentials from the secret, one candidate each (where the packets came from). Each end answers its own
  first checks itself; the packets have shown that the path works. Later checks are real.
- In place of DTLS: SCTP packets sealed with AES-128-GCM, one key per direction, behind 12 bytes (`23`, three
  zeros, a 64-bit number, also the nonce). SRTP is AEAD_AES_128_GCM with keys from the secret.
- SCTP starts from the two INITs (SNAP). Channels have fixed numbers: `input` 0, `tick` 2 (only this one; the
  shed opens no second).
- Instead of SDP: H.264 with payload type 108 (RTX 109), SSRC `5b000001` (RTX `5b000002`), media id `v`, header
  extensions 2 abs-send-time, 3 transport-wide-cc, 4 mid.

Trust is that of `/session`, whose DTLS fingerprints also travel in plain HTTP: Tailscale encrypts the packets
and vouches for the sender. A forged sender address isn't enough to type anything, because the salt goes to the
real owner of the address. The local network has neither, so it always uses `/session`.

### Input messages (data channel `input`, JSON text)

```json
{"t": "pointer", "phase": "down" | "move" | "up", "x": 0.42, "y": 0.17, "button": "left" | "right"}
{"t": "scroll", "x": 0.5, "y": 0.5, "dx": 0, "dy": -0.15}
{"t": "text", "s": "hello@example.com"}
{"t": "paste", "s": "3DBC-83A8"}
{"t": "fill", "s": "<saved password>", "field": "password" | "text"}
{"t": "login", "user": "me@example.com", "s": "<saved password>", "target": {"site": "accounts.example.com", "window": 42}}
{"t": "onepassword", "target": {"site": "accounts.example.com", "window": 42}}
{"t": "key", "k": "enter" | "backspace" | "tab" | "escape" | "left" | "right" | "up" | "down" | "space" | "delete" | "home" | "end" | "pageup" | "pagedown" | "f1" … "f12" | "<char>", "mods": ["cmd", "shift", "alt", "ctrl"]}
{"t": "passkeys"}
{"t": "passkey", "id": 7, "credential": "<base64>", "authData": "<base64>", "signature": "<base64>", "user": "<base64>"}
{"t": "bye"}
```

- `passkeys`, `passkey`: see "Passkeys".
- `bye`: the person left the session. The shed ends it at once instead of waiting for the connection to
  time out, so the window goes back to its place. Apps don't send it when they only go to the background.
  Older sheds ignore it.
- `key`: `<char>` is one character: a letter (either case; `"Z"` = `"z"`), a digit, or one of
  `` ` - = [ ] \ ; ' , . / ``. Unknown keys are rejected. On macOS a character key presses the key
  that types it on the shed's keyboard layout (⌘Z stays ⌘Z on German QWERTZ), read when the daemon
  starts (a layout switch needs a restart); characters the layout has no plain key for use the US key
  position. On Linux `cmd` is sent as `ctrl`. Typing text goes through `text`, not `key`.

Shed → phone (data channel `input`, JSON text):

```json
{"t": "clipboard", "len": 46}
{"t": "clipboard", "len": 0, "tooLong": true}
{"t": "focus", "field": "password" | "text" | null, "site": "account.mirakl.net" | null, "code": true | false, "at": [500, 320] | null, "unreadable": true | false}
{"t": "notice", "text": "Not typed: the field with focus on your Mac isn't a password field. …"}
{"t": "filled", "password": true | false}
{"t": "passkey", "id": 7, "op": "get" | "make" | "check" | "gone", "site": "github.com", "hash": "<base64>", "credentials": ["<base64>"], "user": {"id": "<base64>", "name": "octocat", "displayName": "Mona"}}
{"t": "ended", "reason": "replaced" | "closed"}
```

- `ended`: the shed ends the session on purpose, right before closing the connection (see "Session").
  Viewers treat an unknown `reason` like `closed`; apps ignore unknown `t`, so older apps just see the
  connection drop.

- `code`: the text field asks for a one-time code, judging by its label, placeholder, id and name. The app
  then offers the code from Messages or Mail instead of a saved login. Older sheds omit it.
- `at`: the middle of the field in thousandths of its window's width and height (Linux), so the app can keep
  it in view above the keyboard.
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
  On Linux the same comes from AT-SPI (`object:state-changed:focused` events, role `password text` =
  password; an editable `entry`, `text` or `combo box` = text; the nearest `document web`'s `URI`).
  Chromium reports only with `--force-renderer-accessibility=form-controls`. Without it `unreadable` is
  true: `field` can't become non-null, so the app says that instead of asking for a tap on the field.
- `fill` types a saved login like `text`, but only if the focused field is of kind `field` (checked right
  before typing); otherwise nothing is typed and the shed sends a `notice`. A password never lands in a
  visible field. Sheds that don't send `focus` get plain `text` from the app instead.
- `login` types a whole saved login: into a focused password field the password; into a focused text
  field the username, then Tab, then the password if a password field has focus within 600 ms. The shed
  answers `filled`. With `password: false`, the app offers to fill the password on the next step
  for up to two minutes. Losing focus during navigation preserves it. A different host clears it.
  Nothing focused: a `notice`, nothing typed.
- `focus` reports a lost focus only after 1.2 s, and keeps the last field while a popup is over the
  window: clicking into a field and the dropdowns it opens (autofill lists, password-manager prompts)
  take Accessibility focus for a moment. With the whole screen shown, it follows the app in front.

### Passkeys (Linux sheds)

A browser's "use your phone" QR code needs the phone within Bluetooth range of the shed, by design. From
afar the iPhone is a security key instead: the shed plugs in a virtual USB key (FIDO2 over `/dev/uhid`) and
passes what the browser asks it on to the app. The private keys are made in the iPhone's Secure Enclave and
never leave it; the shed sees only signatures. A passkey has to be saved on the iPhone once per site (the
site's own "add a passkey" page, in a session). Passkeys kept by iOS or a password manager are out of reach.

- The app sends `passkeys` when `input` opens. Only then is the key plugged in, and it is unplugged when the
  session ends. Sheds without it (macOS, no access to `/dev/uhid`) ignore the message and never ask.
- Browsers ask every key about every open prompt, whatever window it is in. The shed passes on only a prompt
  of the window shown: its dialog names the site, or its page belongs to it (AT-SPI). Others wait, unanswered.
  A window that can't be read is passed on; the app names the site in any case.
- `get`: sign in to `site` (the relying party ID). `hash` is the client data hash; `credentials`, if not
  empty, are the only ones the site accepts. The app shows the site and account, asks for Face ID and answers
  with `credential`, `authData`, `signature` (DER, over `authData` and `hash`) and `user` (the user handle).
- `make`: save a passkey for `user` on `site`. `credentials` are those the account already has. The answer has
  `credential`, `authData` (with the new public key, ES256) and `signature` (over the same two, by the new
  key: packed self-attestation), or `"excluded": true` if this iPhone holds one of `credentials`.
- `check`: does the iPhone hold one of `credentials` for `site`? Asked by the browser on its own and answered
  without showing anything: with `credential` or without.
- An answer with only the `id` means there is no passkey here. The browser's prompt then stays as it is.
  Declining needs no message.
- `gone`: the browser stopped waiting for `id`; the app takes the question off the screen.
- The app builds `authData` itself from the site it showed, so a signature is good for that site only.
  Signature counters stay 0 and the backup flags are off: these passkeys exist on one iPhone.

### Sudo with Face ID or Touch ID (Linux sheds)

An agent runs a noninteractive command such as `sudo id -u </dev/null`. The owner reviews the invocation
on the iPhone and approves it once with Face ID or Touch ID. No sudo password passes through the agent.
See [Linux setup and recovery](../apps/linux/README.md#sudo-on-the-iphone).

- **Parts.** The approval plugin (`crates/shedbell-sudo`, installed by root at
  `/usr/local/lib/shedbell/shedbell_sudo.so`) checks each signature against `/etc/shedbell/sudo-keys`.
  The daemon carries messages. The installer configures `Defaults:<user> !authenticate` for one account,
  which must also be in the plugin's `users=` list. Existing sudoers permissions still apply.
- **Scope.** Before requesting a signature the plugin requires standard input to be the null device.
  It rejects files, pipes and terminals, even empty ones. The program and key list must be regular files
  controlled by root. The plugin checks ownership and write permissions along the paths, including the
  directories containing symbolic links and the targets of those links. For sh, bash, dash, ksh, zsh,
  fish, Python and PyPy, it accepts an absolute root-controlled script path or a single `-c` command.
  Perl, Ruby, Node and Lua use `-e` for the inline form. Only `--help` and `--version` are otherwise
  accepted for those interpreter names. Other programs may also interpret files. A signature covers the
  invocation. It cannot freeze the contents of files, configuration, downloads or programs it may use.
  Treat an interpreter, a package installer or a command that starts other programs as authority to run
  further code. Never approve an action whose inputs you do not trust.
- **The statement.** sudo hands the plugin the command it is about to run. The plugin writes it down as compact JSON,
  in this field order: `{"v":1,"host","user","runas","cwd","command","argv","env","nonce","at"}`. The fields:
  - `command`: the resolved path;
  - `argv`: the arguments as sudo will run them;
  - `env`: environment entries as `NAME=value`. The plugin omits expected user and sudo values, an absolute
    `XAUTHORITY`, and display and locale values without a `/` (`TERM`, `LANG`, `LC_*`, `DISPLAY` and the like).
    It shows `PATH` and overrides such as `sudo HOME=… cmd` that can change which code a program loads.
  - `nonce`: 32 random bytes in base64;
  - `at`: epoch ms.

  These exact bytes are the statement. A command, argument or variable that isn't valid UTF-8 is refused, since
  replacing its bytes would make two commands read the same. The app refuses a statement with fields it
  doesn't know. sudo options the statement can't carry are refused before the phone rings: `sudoedit` (it runs
  an "editor" as the user and copies its file back as root), `-g` (`runas_group`), `chroot`, and SELinux or
  AppArmor options. The plugin prints every refusal reason to the terminal, since sudo itself shows it only to
  audit plugins.
- **The signature.** The iPhone signs `authData ‖ SHA-256(statement)`, where `authData` =
  `SHA-256("sudo://" + host) ‖ 0x05 ‖ 00 00 00 00` (user present and verified, counter 0), with ES256 (DER). The
  app computes the hash itself, from the statement it shows, and never takes a hash from the shed. The plugin
  accepts the answer only if:
  - `authData` is exactly those 37 bytes;
  - the credential is one listed for the invoking user;
  - the signature checks out against that key, over its own statement.

  A changed command, a replayed answer or a forged daemon therefore all fail.
- **The key list**, one key per line: `<user> <credential id> <public key x‖y>` (standard base64). The file must be
  owned by root and writable by nobody else, otherwise the plugin refuses every command. A user with no line is
  let through, since sudoers authenticated them as usual, unless the plugin's `users=` option names them: their
  sudoers entry skips the password, so a lost last key must not leave passwordless root. A user may have several
  lines, one per iPhone.
- **Plugin ↔ daemon.** `POST /v1/sudo` on loopback with `{statement, credentials}`. The connection is held until the
  human answers, at most 290 s: `200 {credential, authData, signature}`, or `403 {status}` for declined or
  cancelled. If the plugin disconnects, the request is cancelled. The plugin prints
  "Approve on your iPhone (Shedbell)…" to stderr first. Without an answer, or without a daemon, the command is
  refused. sudo.conf: `Plugin shedbell_approval /usr/local/lib/shedbell/shedbell_sudo.so users=<name>[,…]`, with
  the options `port=` (8641) and `keys=`. sudo loads its default plugins on its own, so this is the only line
  needed.
- **The request.** Its id starts with `r_su`. It never enters the Shedbell history file. The inbox and
  general APIs use a generic reason. Shedbell records only the request ID and status in its service log.
  The system's own sudo audit logging is independent. A sudo request cannot open a video session, read
  the clipboard or be resolved through `/resolve`.
- `GET /v1/requests/{id}/sudo` (both phone APIs, `Cache-Control: no-store`) returns `{statement, credentials}` for a
  command, or `{question}` for setup. `credentials` are those root listed for the user. The app signs with one of
  them. If it holds none, it says so and leaves the request open, because another iPhone may hold one. With no
  `credentials`, it uses its newest key for the site. `question` is a passkey `make` question (see "Passkeys") for site `sudo://<host>`
  with `credentials: []`, and `user.id` is random for each setup. Once the request is closed, the route returns 410.
- `POST /v1/requests/{id}/sudo` takes `{credential, authData, signature}` (base64), plus `id` for setup, and
  returns 204. It returns 410 if the request is closed. An answer without a signature counts as a decline. The
  app declines with `/decline`.
- **The app's rules.**
  - The sudo screen signs only `sudo://` sites.
  - The passkey prompt of a session never offers or signs a site that contains `://`, so a session can't get a
    statement signed.
  - The app shows `host`, invoking `user`, target `runas`, `cwd`, the resolved program, shell-quoted
    `argv` and the listed environment variables. It escapes control and bidi characters.
  - Sudo keys require the current biometric enrollment in the Secure Enclave. The device passcode
    cannot authorize signing. Website passkeys retain their existing policy.
  - Only a key for the host and invoking account is eligible. An iPhone without a matching key leaves
    the request open for other phones.
- **Setup.** `shedbell sudo setup` posts `POST /v1/sudo/setup` on loopback and waits. The daemon checks
  the new key's signature over the registration data and this request's random challenge before returning
  the key line in `answer`. An interrupted response may mean the shed already has the public key. The
  iPhone keeps its local key in that case. The CLI and iPhone show the same SHA-256 fingerprint of the
  raw public key (`x ‖ y`, lowercase hex). The owner compares them before starting the root installer.
  The installer tests the proposed configuration with the installed sudo in a private mount namespace.
  It checks for rejection without a key and requires a signed `/usr/bin/id -u` with the new key.
  The password exemption is installed last and removed first during recovery.

### Popups (macOS sheds)

A window session captures the bare window. While a popup is up (checked every 120 ms, kept 2 s after it
closes), the session shows that region of the screen instead, whichever process owns the popup: menus,
autofill lists, password prompts, system sign-in dialogs. A popup is a window in front of the target that
overlaps it; windows that float there all along (taken at session start), the menu bar, and normal
windows covering most of the target don't count. The switch updates the running stream, without a new
encoder, a keyframe or raising any window, since a raise would close the popup. If a popup sticks out of
the window, the video grows to include it (a new capture; the phone follows from the next keyframe) and
input coordinates map to the region shown.

- `clipboard` is sent when the shed's clipboard changes to text during a session (polled every 300 ms on its
  own thread, off the media loop). It carries only the length (characters), never the content. If the change
  follows the person's own copy, click or tap within 2.5 s, the app fetches `/clipboard` at once, puts the
  text on the phone's clipboard and says so. An agent's copy at any other time only offers "Use copied text".
  Text over 256 KB comes as `"tooLong": true` with `len` 0 and is not offered. Not sent for Shedbell's own
  writes (`paste` and its restore) or for private entries.
- In the receive core (`shedbell_rx.h`) such messages arrive as state `SB_STATE_MESSAGE` with the JSON as `detail`.

- `x`, `y` ∈ [0, 1], origin top-left of the video frame.
- `scroll` `dx`/`dy` are fractions of the frame's width/height (a full-height swipe is `dy: 1`), so they
  don't depend on the stream resolution. Positive `dy` scrolls content down (like a trackpad swipe up).
- `mods` is optional (default none). Letter keys exist for shortcuts: `c` + `cmd` copies on the shed
  (the clipboard watcher then offers the text to the phone), `a` + `cmd` selects all.
- `text` (and `fill`) is typed one key event per character. `paste` puts `s` on the shed's clipboard and presses
  ⌘V (the shed's previous clipboard is restored shortly after); use it for pasted content, which
  fields like split one-time-code inputs only accept as a paste. The pasted text is marked secret for
  clipboard managers. On a Mac it isn't offered to the person's other devices, and everything that was on the
  clipboard comes back, or only its text if that is more than 64 MB or its app takes longer than 300 ms to
  hand it over (its text is waited for without a limit). On Linux the shortcut is Ctrl+V, in
  terminals Ctrl+Shift+V (and `c` + `cmd` Ctrl+Shift+C, since Ctrl+C would interrupt the program there).
  Also only on Linux: if the app that owns the previous clipboard doesn't hand it over within 2 s, `s` is
  typed and the clipboard stays as it is. Over 200 characters or with line breaks it is pasted after 10 s
  instead, and the clipboard is empty afterwards.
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

A push that was not sent, because there was no connection (network, DNS, TCP or TLS; 5 s at most), is tried
again after 1, 2, 4, 8 and 15 s, for each phone on its own. Once a push reached the relay or APNs it is never
repeated, whatever the answer (an error counts towards the relay's limits, and a 502 or no answer within 10 s
may hide a push that rang). A late push rings only for the machine's 3 newest open requests, so that an outage
leaves the relay's limit to new ones, and not at all once the request is closed or past its time, or an app
fetched it (`GET /v1/requests/{id}`, `/1password` or `/sudo`) or started a session. That is checked when the connection
stands, just before the push is handed over.

Once a request that rang is closed, half a second later every phone gets a **take-back**, a silent background
push (`apns-push-type: background`, priority 5), and the app removes those notifications:

```json
{"aps": {"content-available": 1}, "closed_request_ids": ["r_8f3k2m", "r_8f3k1a"]}
```

It names all requests that rang and closed within the last 24 hours, latest first, at most 20. iOS delivers
background pushes as it sees fit, a few an hour at worst, and never to an app the user swiped away in the app
switcher; repeating the latest ones lets the next push make up for a lost one. A phone whose retry was already
under way when the request closed gets another take-back once it rang.

### Push relay (`https://push.shedbell.com`)

Sheds must not hold the app's APNs key, so pushes go through a small stateless relay (Cloudflare Worker,
`services/relay`, open source and self-hostable). The relay holds the APNs key and a 256-bit
`HANDLE_KEY`; it stores nothing.

| method | path | body | response |
|---|---|---|---|
| POST | `/v1/handles` | `{apns_token, environment}` | `{push_handle}` = base64url(AES-256-GCM(HANDLE_KEY, `{apns_token, environment}`)), random 96-bit nonce prefixed |
| POST | `/v1/push` | `{push_handle, request_id}` | 204, or 410 when APNs says the token is gone (the shed then drops the device), 429 when rate-limited (`Retry-After`), 400 for malformed input or a handle this relay didn't issue, 502 when APNs fails otherwise |
| POST | `/v1/take-back` | `{push_handle, request_ids}` (1 to 20) | like `/v1/push`; sends the take-back. A path of its own, because a relay without it would ring instead |

- The **app** calls `/v1/handles` after registering for pushes. It registers the token and, when available,
  the handle with the shed. Relay mode sends only the handle and request ID to `/v1/push`.
  Direct mode uses the token.
- The relay builds the payload itself; the shed sends nothing but the handle and request id
  (`request_id` must match `^r_[0-9a-z]{1,32}$`).
- Rate limits: 20 pushes per phone (all handles of one APNs token) per 10 minutes, 120 pushes per client
  IP (IPv6: per /64) per 10 minutes, the same again for take-backs, 60 `/v1/handles` calls per client IP per 10 minutes.
  The phone and IP limits are checked at once, so a push or take-back refused for its client IP still
  counts against the phone.
- "Token gone" (410) = APNs 410, or reason `BadDeviceToken`, `DeviceTokenNotForTopic`, `ExpiredToken`.
- Shed config: `~/.shedbell/push.json` `{"relay": "https://push.shedbell.com"}` (default). A shed with
  `~/.shedbell/apns.json` keeps pushing directly (developer and self-hosting mode).

## Local network API (`<shed LAN address>:8642`, HTTPS)

The daemon accepts enrolled LAN clients over pinned HTTPS. The iPhone and Mac apps currently
connect over Tailscale. The 1Password approval endpoint requires the owner's Tailscale identity
and is unavailable over the LAN.

- **Listener**: TCP 8642 on all interfaces, TLS 1.3 only, with a self-signed ECDSA P-256 certificate the
  shed generates once (`~/.shedbell/lan/cert.pem` + `key.pem`, 0600). Its **fingerprint** is
  base64url(SHA-256(certificate DER)), no padding. The phone pins it; there is no CA.
- **Who may connect**: only peers from private addresses (IPv4 10/8, 172.16/12, 192.168/16, 169.254/16,
  100.64/10; IPv6 fc00::/7, fe80::/10; loopback for tests). Others are closed without a response.
- **Auth**: `Authorization: Bearer <device token>` on every request. Tokens are 256-bit random,
  base64url; the shed stores only SHA-256 hashes (`~/.shedbell/lan/devices.json`:
  `[{device_id, name, token_sha256, created_at, last_seen_at}]`, at most 16 devices, oldest unused dropped).
  Missing or unknown token: 401 (body: plain-text reason). More than 20 failures from one address in
  10 minutes: 429 for the rest of that window.
- **Off switch**: `lan=0` in `~/.shedbell/flags` (no listener, no advertisement). Default on.
- **Discovery**: Bonjour/DNS-SD service `_shedbell._tcp` on port 8642, instance name = `sid`, TXT
  `v=1`, `sid=<shed id>`. `sid` is the first 16 hex characters of SHA-256(certificate DER): random,
  because the certificate's key is, and it changes with the certificate (so it doesn't leak the tailnet
  name or account to the local network). Uses the system responder (mDNSResponder on macOS,
  Avahi or an in-process responder on Linux).
- **Video**: a session requested over the LAN binds its UDP socket to the local address the request
  arrived on, port from 8643–8652 (fixed range, so a firewall can allow it; on Linux with ufw:
  `ufw allow proto tcp from 192.168.0.0/16 to any port 8642` and
  `ufw allow proto udp from 192.168.0.0/16 to any port 8643:8652`). WebRTC's DTLS fingerprint travels in
  the SDP over the pinned TLS connection, so the media is authenticated end to end as before.

| method | path | auth | body | response |
|---|---|---|---|---|
| POST | `/v1/lan/enroll` | tailnet: owner (whois); LAN: `code` from the pairing QR | `{device_id, name, code?}` | `LanEnrollment`; 401 bad or expired code (counts as a failure), 503 while `lan=0` |
| GET | `/v1/lan` | tailnet owner or LAN token | – | `LanInfo` |
| Other phone routes except 1Password approval | | LAN token | | as on the tailnet |

```json
// LanInfo
{"sid": "3f9c0a7d5e21b864", "fingerprint": "q8N…", "port": 8642, "addresses": ["192.168.178.20"], "enabled": true}
// LanEnrollment = LanInfo + the device's token (shown once; re-enrolling the same device_id replaces it)
{"sid": "…", "fingerprint": "…", "port": 8642, "addresses": ["192.168.178.20"], "enabled": true, "token": "…"}
```

- `device_id`: a random id the app makes once per installation (UUID), `name`: the iPhone's name.
- `addresses`: the shed's current RFC 1918 IPv4 addresses on physical interfaces (no tailnet, loopback,
  link-local, VPN tunnels or VM/container bridges), best first (the default route's first, then
  Ethernet/Wi-Fi, then the rest). Clients can cache them for networks that block multicast.
- Successful authenticated responses can include `Shedbell-LAN: <sid>;<comma-separated addresses>` for address discovery.
- `shedbell lan reset` makes a new certificate and `sid` and forgets every device token (phones re-enroll
  over the tailnet, or by scanning a new pairing code).

## Phone contact and delivery (agent feedback)

The shed records what it knows about each request reaching the human, so an agent isn't left waiting in
silence:

- `Request` gains `pushed_at` (ms, last successful push), `push_error` (text, last failed push, cleared on
  success), `seen_at` (ms, last time the human opened it while pending: `GET /v1/requests/{id}` or a session
  start), `session_at` (ms, last session start). All optional, `null` until they happen. Lists don't count
  as seen, because inboxes poll them with nobody looking. So an app fetches a request by id only once the
  human opened it.
- `/v1/status` gains `phone: {last_contact_at, via: "tailnet" | "lan" | null, last_trouble?}`: the last
  authenticated request from any phone (since the daemon started), `lan: {enabled, port, addresses,
  devices, last_contact_at, error?}` (`lan.last_contact_at`: newest `last_seen_at` of the enrolled devices,
  kept across restarts), and `session_request`: the id of the request a live session is streaming, or
  `null`.
- `POST /v1/requests/{id}/report` also takes `{"t": "reach", "waited_ms", "via": "tailnet"|"lan",
  "tailnet": "working"|"slow"|"stuck"|"off"}` from the app when it reached the shed only after retrying or
  over the LAN. Logged (`[reach] …`) and kept as `phone.last_trouble` (`{request_id, at, waited_ms, via,
  tailnet}`, unknown values `null`) in `/v1/status` for the Mac app.
- After each session the app reports how it ran, in the same way: `{"t": "session", "request", "at" (ms),
  "seconds", "app" (build), "networks": ["wifi"|"cellular"|"other", …], "opening": {"connected", "picture"} (ms),
  "answers", "answerMedian", "answerP95", "answerMax" (ms from a click or key to the first changed picture),
  "quiet", "quietMs", "quietLongestMs" (spells without anything from the shed), "lost": [reason, …]}`. Times
  and counts only, never what was shown or typed. Logged as `[view] <id> …`; a report that doesn't get
  through is sent after the next session (the 20 newest are kept).

The MCP `wait` result for a still-pending request explains the delivery state in one sentence, the first
that applies (what the phone did beats what the push did): session active on this request → "the human is
working on it right now"; seen or session started → "the human looked at it N min ago"; push failed or no
phone registered → "the human was not notified (reason), tell them in your chat"; pushed ≥ 90 s ago and
never seen → "the notification went out N min ago but the iPhone hasn't opened the request; if it matters
now, also tell the human in your chat"; otherwise nothing. `request_human` looks after 5 s: if nobody was
notified, the whole wait is capped at 60 s so the agent hears it soon. If the screen is locked and no session is
live on the request, a further sentence says that nobody can open the window from the phone until it's unlocked,
and that the request stays open. It rings and waits as always.

The 0.2.1 Tailscale warning (and its 60 s wait cap) stays for when the phone has no way in: Tailscale down
on the shed and the LAN path off, failing, or never used. It is left out when a phone reached the shed
over the LAN in the last 10 minutes, or already fetched this request; it becomes a softer note ("the
iPhone can still open it over the Wi-Fi when it's on the same network", no cap) when a phone used the LAN
path in the last 30 days.

## Pairing (QR)

The Mac app shows a QR code with

```
shedbell://pair?v=1&host=<MagicDNS name>&ip=<tailnet IPv4>&name=<shed display name>&owner=<login name>
  &sid=<shed id>&fp=<LAN certificate fingerprint>&lan=<private IPv4s, comma-separated>&code=<enroll code>
```

- `sid`, `fp`, `lan`, `code` (added with the local network API; absent when `lan=0`): enough to pair and
  enroll over the LAN alone, when Tailscale on the phone doesn't work yet. `code` is 128-bit random
  base64url, valid 15 minutes from when `/v1/pairing` made it, usable by several phones in that window;
  the shed keeps the last 3 codes. `/v1/pairing` (polled while the pairing window is open) returns the
  same code until it is 5 minutes old, so the QR code stays put and a scanned code has ≥ 10 minutes
  left. `lan` is left out when the shed has no such address. Clients may ignore these parameters.

- Treat the QR code as a secret while the enrollment code is valid. The current iPhone app uses
  the Tailscale address and owner identity. It ignores the LAN extensions.
- Parsing: `v` defaults to 1; a higher `v` asks the user to update the app. At least one of `host` / `ip` is
  required; `ip` must be IPv4 (the receive core is IPv4-only). `name` and `owner` are optional (display only).
  Unknown parameters are ignored, so later versions can add fields.
- Typing the address by hand stays available as a fallback.

## Shed status (local API, for the Mac app)

| method | path | response |
|---|---|---|
| GET | `/v1/status` | `{version, tailscale: {ok, ip, host, owner, error?}, permissions: {screen_recording, accessibility}, push: {mode: "relay"\|"direct"\|"off", devices}, pending, session_active, session_request, stay_awake: {while_agents, agents_working}, phone, lan}` (`phone`, `lan`, `session_request`: see Phone contact and delivery) |
| GET | `/v1/pairing` | `{url}`: the pairing URL above |
| GET | `/v1/requests` | `[Request]`, pending only (`?all=1` for every closed one the daemon has in memory too); same shape as on the tailnet |
| GET | `/v1/doctor` | Linux only: `[{name, ok, fix}]`, what `shedbell doctor` prints |

- `/v1/status` always answers, also while Tailscale is down (`tailscale.ok: false` + `error`); `/v1/pairing`
  returns 503 with the reason until the shed has a tailnet address.
- `permissions` are what macOS grants the daemon's responsible process (Shedbell.app).
- Development: `SHEDBELL_HOME` (instead of `~/.shedbell`), `SHEDBELL_LOCAL_PORT`, `SHEDBELL_TAILNET_PORT`,
  `SHEDBELL_LAN_PORT` (session UDP then uses the next 10 ports) run a second daemon beside the installed
  one; the CLI, MCP server and hook honour `SHEDBELL_LOCAL_PORT` too.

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

- `request_human({reason, app?, title?, ask?, login?, expires_minutes?, wait_seconds?})` → creates a request, waits up to `wait_seconds`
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
- `cancel_human_request({id})` → withdraws it, or says that the human was faster.
- `list_human_requests({})` → what is still open on this machine, also from earlier sessions. `request_human` lists
  this session's older open requests in its result, so the agent cleans up after itself.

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
