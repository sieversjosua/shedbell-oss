import { clockFor, stateAt, type Clip, type Story, type WindowPoint } from "./story";

/**
 * Where the Mac cursor sits, in points of the captured 1120 × 700 Chrome window. The page's
 * viewport starts 86.75 pt down (measured on the captures: Sign in at 559.75 × 435.75, Authorize
 * at 653.75 × 433.75), so a demo-window point maps to the Chrome window 6.75 pt lower. The phone's
 * pointer starts at the demo window's centre, 560 × 350.
 */
const START: WindowPoint = { x: 560, y: 357 };

/**
 * The hero: Claude Code needs a sign-in. Push, tap, the whole window, a pinch into the form, Sign
 * in, Authorize, Done. Recording public/signin/recording.mp4 (30 fps, 24 s), moments from frame
 * differencing on the constant-frame-rate master:
 *   1.43–2.47 banner slides in   3.47 banner tapped, "Connecting"   4.33 the whole landscape window
 *   8.73–9.67 pinch into the sign-in column   11.93–12.63 pointer to Sign in   13.87 authorize page
 *   16.40–17.23 pointer to Authorize   18.47 "You're all set"   20.70 Done tapped, inbox
 */
const SIGN_IN_CLIPS: readonly Clip[] = [
  { name: "Push, tap, session opens", from: 0.8, src: 0.4, duration: 4.8 },
  { name: "The whole window, pinch into the form", from: 5.6, src: 8.2, duration: 2.2 },
  { name: "Pointer to Sign in, click", from: 7.8, src: 11.6, duration: 2.9 },
  { name: "Pointer to Authorize, click", from: 10.7, src: 16.1, duration: 2.8 },
  { name: "Done", from: 13.5, src: 20.3, duration: 3.0 },
];
const signIn = clockFor(SIGN_IN_CLIPS);
const SIGN_IN_DONE = signIn(20.7);

export const SIGN_IN: Story = {
  durationSeconds: 17,
  folder: "signin",
  stillUntil: 0.8,
  clips: SIGN_IN_CLIPS,
  cues: {
    bannerTap: signIn(3.47),
    sessionOpen: signIn(4.33),
    pinchStart: signIn(8.73),
    tapDone: SIGN_IN_DONE,
    resetStart: 17 - 0.55,
  },
  mac: {
    states: ["filled", "pressed", "authorize", "authorize-pressed", "done"],
    stateAt: stateAt("filled", [
      [signIn(13.67), "pressed"],
      [signIn(13.87), "authorize"],
      [signIn(18.27), "authorize-pressed"],
      [signIn(18.47), "done"],
    ]),
    moves: [
      { start: signIn(11.93), end: signIn(12.63), from: START, to: { x: 560, y: 436 } },
      { start: signIn(16.4), end: signIn(17.23), from: { x: 560, y: 436 }, to: { x: 654, y: 434 } },
    ],
  },
  terminal: {
    lines: [
      { at: 0, parts: [{ text: "claude ›", tone: "muted" }, { text: " signing in…" }] },
      { at: 0.6, parts: [{ text: "claude ›", tone: "muted" }, { text: " waiting for you" }] },
      { at: SIGN_IN_DONE + 0.25, parts: [{ text: "claude ›", tone: "muted" }, { text: " continuing" }] },
    ],
  },
};

/**
 * The code comes back: Codex needs the one-time code a device login shows. Push, tap, a pinch,
 * Allow, Copy code (⌘C on the Mac), "Use copied text", Done: the code is the agent's answer.
 * Recording public/code/recording.mp4 (30 fps, 28 s):
 *   1.43–2.43 banner slides in   3.47 banner tapped   4.33 the whole landscape window
 *   8.70–10.07 pinch   12.00–12.93 pointer to Allow   14.23 the code page
 *   16.67–17.73 pointer to Copy code   19.00 "Copied", the chip appears   22.20 chip tapped, the
 *   answer filled in   25.03 Done tapped, inbox
 */
const CODE_CLIPS: readonly Clip[] = [
  { name: "Push, tap, session opens", from: 0.8, src: 0.6, duration: 5.0 },
  { name: "The whole window, pinch into the page", from: 5.8, src: 8.4, duration: 2.0 },
  { name: "Pointer to Allow, click", from: 7.8, src: 11.8, duration: 3.0 },
  { name: "Pointer to Copy code, click", from: 10.8, src: 16.4, duration: 3.6 },
  { name: "Use copied text", from: 14.4, src: 21.6, duration: 1.4 },
  { name: "Done", from: 15.8, src: 24.5, duration: 3.0 },
];
const code = clockFor(CODE_CLIPS);
const CODE_DONE = code(25.03);
const ALLOW: WindowPoint = { x: 654, y: 418 };
const COPY: WindowPoint = { x: 560, y: 338 };

export const CODE: Story = {
  durationSeconds: 19.4,
  folder: "code",
  stillUntil: 0.8,
  clips: CODE_CLIPS,
  cues: {
    bannerTap: code(3.47),
    sessionOpen: code(4.33),
    pinchStart: code(8.7),
    tapDone: CODE_DONE,
    resetStart: 19.4 - 0.55,
  },
  mac: {
    states: ["confirm", "confirm-pressed", "code", "code-pressed", "copied"],
    stateAt: stateAt("confirm", [
      [code(14.03), "confirm-pressed"],
      [code(14.23), "code"],
      [code(18.8), "code-pressed"],
      [code(19), "copied"],
    ]),
    moves: [
      { start: code(12), end: code(12.93), from: START, to: ALLOW },
      { start: code(16.67), end: code(17.73), from: ALLOW, to: COPY },
    ],
  },
  terminal: {
    lines: [
      { at: 0, parts: [{ text: "codex ›", tone: "muted" }, { text: " nimbus login" }] },
      { at: 0.6, parts: [{ text: "codex ›", tone: "muted" }, { text: " waiting for the code" }] },
      {
        at: CODE_DONE + 0.25,
        parts: [{ text: "codex ›", tone: "muted" }, { text: " got " }, { text: "K7QM-4TXD", tone: "code" }],
      },
      {
        at: CODE_DONE + 0.9,
        parts: [{ text: "codex ›", tone: "muted" }, { text: " ✓", tone: "ok" }, { text: " signed in to Nimbus" }],
      },
    ],
  },
};
