# Landing loops for shedbell.com

Two stories on one stage, each one continuous shot, made with Remotion, rendered into `../public/media/`:

- `HeroDesktop` / `HeroMobile` (17 s): Claude Code needs a sign-in. Top of the page.
- `CodeDesktop` / `CodeMobile` (19.4 s): Codex needs the one-time code a device login shows; the
  code comes back as the answer. The "When the agent needs a code" section.

Desktop is 2400 × 1000, mobile 1080 × 1350 (shown on phones). Each in `light` and `dark` (the
video's background must equal the page's), as H.264 MP4 and VP9 WebM, plus `*.webp` (frame 0, the
poster and loop point) and `*-still.webp` (the key moment, shown instead of motion).
`scripts/render.sh` renders everything; `scripts/render.sh code desktop light` one variant.

## The shot

Wide: the agent's Chrome window on the Mac, a normal landscape 1120 × 700 window (a real capture,
`public/signin/mac-*.png`, from `WIN_W=1120 WIN_H=700 ../prototypes/p6/capture/capture.sh`), its terminal
in front (`claude › signing in…` then `waiting for you`), the iPhone at rest. The push arrives; the
camera eases to the phone; one tap opens the same window in Shedbell, the whole landscape window
fitted to the phone's width. The camera pulls back to hold both devices; the phone pinches into the
sign-in column (the Mac window stays as it is), its pointer drags to Sign in and the Mac cursor moves
with it; the phone taps and the Mac button presses and the page changes in the same frame; the same
for Authorize. Done; the terminal prints `claude › continuing`; the camera returns to the opening
framing and the three screens dissolve back to their opening state so the last frame equals the first.

The code story is the same shot with the Nimbus device login (`public/code/mac-*.png`, from
`SITE=nimbus` and the same capture script): Allow, Copy code (the Mac shows Copied), "Use copied
text" on the phone, Done; the terminal prints `got K7QM-4TXD` and `signed in to Nimbus`.

The phone plays the real app recorded in the simulator (`public/<story>/recording.mp4`, from
`../prototypes/p6/capture/record-phone.sh` with the debug-only `-demoCaptureLandscape` window;
`TEST=testCodeFlow REQUEST=r_demo_code` for the code story; made constant-frame-rate at 30 fps,
scaled to 906 × 1970 and trimmed). The push is the relay's exact payload ("Shedbell", "An agent
needs you"). Check every take with a contact sheet: the simulator recorder sometimes drops seconds
(a pointer move or a pinch missing), and then the take has to be recorded again. `src/stories.ts`
holds each edit (the clips, the dead stretches cut) and derives every Mac and terminal cue from the
recording's clock (`src/story.ts` has the types); `src/Hero.tsx` is the shared scene;
`src/layouts.ts` places the devices and the three camera framings (on the portrait format the Mac
window runs off the left edge, the phone stands in front of it).

## Work on it

```sh
npm install
npm run dev          # Remotion Studio
npm run lint         # eslint + tsc (no `any`)
scripts/render.sh    # everything into ../public/media/ (a few minutes per variant)
```

Fonts are the system's (SF Mono/Menlo for the terminal), so render on a Mac.
