# shedbell.com

Static site for Shedbell: landing page, download and setup, privacy policy, imprint. Plain HTML and
CSS, two small scripts (the hero loop's variant picker on the landing page, copy buttons on the
download page), no framework, no trackers, no external fonts or CDNs. Light and dark follow the system. Served as a Cloudflare Worker with static assets
(`wrangler.toml`), separate from the push relay Worker `shedbell-relay` (`services/relay`,
push.shedbell.com), which this project never touches.

| path | file |
|---|---|
| `/` | `public/index.html` |
| `/download` | `public/download.html` (Mac DMG, iPhone App Store link, setup, manual MCP config) |
| `/privacy` | `public/privacy.html` |
| `/imprint` | `public/imprint.html` (English + German Impressum) |
| `/downloads/Shedbell-0.2.0.dmg` | the notarized Mac app (`/download/mac` redirects to the current one) |
| `/assets/*` | `site.css` (every page), `home.js` (landing), `copy.js` (download), favicon, screenshots (WebP), OG image |
| `/media/*` | the landing's two loops, `hero-*` (the sign-in, top of the page) and `code-*` (the one-time code coming back): `{hero,code}-{desktop,mobile}-{light,dark}.{mp4,webm,webp}` and `*-still.webp`, rendered from `hero-video/` (Remotion) |

`public/_headers` sets the security headers (strict CSP, no inline script or style) and caching;
`public/_redirects` offers `/impressum` and `/datenschutz`.

## Before deploying your own copy

Choose your own domain and contact address. Update the routes in `wrangler.toml`, review the
links in `public/` and replace the operator details, postal address and privacy information
in `imprint.html` and `privacy.html`. The open-source distribution omits the operator's address.
Supply your own signed download and checksum as described below.

## Preview locally

```sh
cd site
npm install            # wrangler
npm run dev            # http://127.0.0.1:8787
```

Screenshots for review (desktop and iPhone widths, light and dark) plus a console-error and failed-request check:

```sh
npm run dev -- --port 8788 &
python3 -I scripts/shots.py            # writes design/site-screens/*.png; needs `pip install playwright` + chromium
python3 -I scripts/landing-posters-check.py  # each visitor fetches only their own two posters; needs webkit too
python3 -I scripts/og.py               # re-renders public/assets/img/og.png after copy changes
```

## Deploy (human steps)

Prerequisites: the Cloudflare account that owns the `shedbell.com` zone (it already hosts the relay).

```sh
cd site
npm install
npx wrangler login
npx wrangler deploy
```

The first deploy creates the Worker `shedbell-site` and, because the routes are `custom_domain = true`,
the DNS records and certificates for `shedbell.com` and `www.shedbell.com`. Needs the zone to have no
conflicting A/AAAA/CNAME records on the apex and `www` (delete placeholder records first). Later deploys
are the same command; assets are content-hashed and only changed files are uploaded.

Smoke test after deploy:

```sh
curl -sI https://shedbell.com/ | grep -i "content-security-policy\|strict-transport"
curl -sI https://www.shedbell.com/download        # 200 (www → apex redirect: add a Cloudflare Redirect Rule; asset _redirects only allow relative URLs)
curl -sI https://shedbell.com/download/mac        # 302 → /downloads/Shedbell-0.2.0.dmg
curl -s -o /dev/null -w '%{http_code}\n' https://shedbell.com/nothing   # 404
curl -sI https://push.shedbell.com/v1/push        # still the relay (405/400), untouched
```

## The DMG

`public/downloads/Shedbell-0.2.0.dmg` is a copy of `dist/Shedbell-0.2.0.dmg` (7.0 MB, notarized,
SHA-256 `86556209…dd7837`, shown on the download page) and is served as a static asset. Reasons: well
under the 25 MiB per-file limit of Workers static assets, no extra bucket or billing, one deploy
command, and the download stays on the same origin with the same security headers. The root
`.gitignore` ignores `*.dmg`, so the file is not in git: a fresh checkout needs it copied in from `dist/`
before deploying. GitHub Releases is the alternative the Homebrew cask will want anyway.

New release: copy the new DMG into `public/downloads/`, update the version, size, and SHA-256 in
`download.html`, update the `/download/mac` line in `_redirects`, delete the old DMG, then deploy.

## Screenshots and video

The in-app examples in `public/assets/img/app/` come from the iOS simulator in demo mode. Run
`python3 -I scripts/og.py` to render the social preview image.

The [video project](hero-video/README.md) combines a Chrome window from
`prototypes/p6/capture/capture.sh` with a recording of the iPhone app in demo mode.
Set `SIM` to your simulator UDID before running `record-phone.sh`. The home page selects
a light or dark version for each screen size and shows a still when reduced motion is enabled.
