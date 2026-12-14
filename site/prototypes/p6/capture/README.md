Capture tooling for prototype 6 (nothing here ships; the page only needs ../index.html and its assets).

Mac window (real Chrome, `screencapture -l`): quarry.html + serve.py mirror the app's demo sign-in page
(apps/ios/Shedbell/Demo/DemoRenderer.swift). `capture.sh launch` opens a separate Chrome with its own
profile and `quarry.dev` mapped to the local https server; `capture.sh shoot` writes
/tmp/p6-mac/mac-<state>.png for filled, pressed, authorize, authorize-pressed, done. Needs Screen
Recording for the terminal and the display awake; with the Mac screen locked the traffic lights come
out grey (re-run once unlocked). Then: cwebp -q 80 -resize 960 0 mac-<state>.png -o ../mac-<state>.webp
The hero video (site/hero-video) uses a landscape window: `WIN_W=1120 WIN_H=700 OUT=/tmp/p6-mac-wide
capture.sh launch|shoot` (2240 × 1400 px); the video paints the traffic lights itself. `SITE=nimbus`
captures nimbus.html instead (the Nimbus device login: confirm, confirm-pressed, code, code-pressed,
copied) for the code video; serve.py picks the page by Host.

Phone (screen recording of the simulator): see phone-frames/README.md and record-phone.sh
(`TEST=testCodeFlow REQUEST=r_demo_code` records the code video; the push is the relay's payload). For the
hero the test launches the app with `-demoCaptureLandscape YES` (debug builds only: a 1120 × 700
demo window) and pinches into the form before clicking. Before recording: an English simulator
(`simctl spawn <udid> defaults write .GlobalPreferences AppleLanguages -array en-US`, AppleLocale
`en_US`, then reboot the simulator, or the push banner says "jetzt") and `simctl ui <udid>
appearance dark` (a reboot resets it to light). The first run after a reboot came out wrong (the
session opened on a later page and the recorder dropped frames); the second run was fine, so check
the result with a contact sheet. The
recording is variable-frame-rate; make a constant-frame-rate master first
(ffmpeg -i phone.mov -vf "fps=30,scale=560:1218" -crf 18 full.mp4), locate the banner / session /
click transitions on it (frame differencing), cut, and put the clip times into the `cues` table in
../index.html so the Mac window swaps on the video's clock.

Screenshots: shots.py (Playwright) renders ?t=<seconds> moments at 2x in both colour schemes.
Note for frame recordings of the live page: page.screenshot() stalls video playback in headless
Chromium; use CDP Page.startScreencast (frames arrive without blocking) to see real timing.
