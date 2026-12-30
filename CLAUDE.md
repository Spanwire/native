# CLAUDE.md

Spanwire's apps: the web UI bundled in a Tauri app (Rust), with this machine's stations over their local doors. Decided in Spanwire/spanwire's ADR 0069; issues live in Spanwire/spanwire (map #305), not here. Read README.md first.

## Commands

```sh
npm ci
npm run build                                   # the macOS app, unsigned
npm run build:linux                             # the .deb, on Linux
(cd src-tauri && cargo test)                    # the door client against testdata/wire/local, the hub client against a fake hub
git tag -a vX.Y.Z -m "<headline>" origin/main    # then push the tag: releases the Mac app (README, Releasing)
node --test scripts/*.test.mjs              # the release's scripts
node --test src-tauri/src/*.test.mjs        # the bridge's live streams against a fake of Tauri's IPC; that the app logs nothing
npm run acceptance                              # the app with its web UI in a window against a fake hub (#318): sign-in, the Sessions page live, no token in the page
scripts/web.sh <commit>                         # the web UI's app build (Spanwire/web's build:native) into web/, pinned in web/VERSION
(cd src-tauri && cargo clippy --all-targets -- -D warnings)
npm run format                                  # Prettier and cargo fmt (format:check in CI)
```

Rust comes from Homebrew's rustup: `export PATH="$(brew --prefix rustup)/bin:$PATH"`.

## Rules that break things when missed

- The web view shows only the bundled pages (`bundled()` in `main.rs`); never load the hub's pages or any remote URL into it, and grant no capability to a remote origin. That is what keeps local stations' data from the hub's code (ADR 0065, 0069).
- No token in the page: the token stays in `hub.rs` and the keychain; the page reaches only `/api/v1` through `hub_request` and `/api/live` through `hub_stream_open`, never another path of the hub.
- `web/` is built, never edited: change the UI in Spanwire/web, then `scripts/web.sh` with its commit. CI builds nothing of the UI: it tests the app with the `web/` pinned here.
- The app logs nothing, so no local station's data ends up in a log: no log crate or plugin, no print outside the acceptance build's reports, no `console` in the bridge (`no-logs.test.mjs`).
- The `acceptance` feature (tokens in memory, no browser, `acceptance/driver.js` injected into every page, the `acceptance_report` command) is for `npm run acceptance` only, never a release build.
- Public platform APIs only (no `macOSPrivateApi`, no transparent window), so the App Store stays possible.
- The app adds no styles to the web UI: its look inside the app is the web UI's own CSS under `html.spanwire-native`.
- `testdata/wire/local` is a copy of Spanwire/spanwire's `wire/fixtures/local`: Spanwire owns the wire; a change goes there first.
- Branches and commits: `native-<issue>-<slug>`, `NATIVE #<issue>: <summary>`, with the issue in Spanwire/spanwire (`Spanwire/spanwire#<n>` in PR bodies).
