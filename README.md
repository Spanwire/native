# Spanwire

Spanwire's apps: the web UI, bundled in a [Tauri](https://tauri.app) app, with this machine's stations reached straight through their local doors. macOS first; Windows and Linux next, iPhone and Android later. Why, and what it may and may not do: ADR 0069 in Spanwire/spanwire.

- **The web UI is bundled.** The app shows only its own pages; any other address opens in the system browser, so no code from the hub sees a local station's data. `web/` holds the web UI's app build (Spanwire/spanwire's `npm run build:native`) at the commit in `web/VERSION`; `scripts/web.sh <commit>` brings in another one.
- **This machine's stations** open a local door each (station ADR 0017): a Unix socket in `~/Library/Application Support/Spanwire/stations/` that lets in only Spanwire's signed app. `src-tauri/src/door.rs` is the door's client.
- **The app signs in to the hub** as a native OAuth client (Spanwire/spanwire ADR 0067, 0068): it registers itself once by dynamic client registration, then runs the authorization code flow with PKCE in the system browser, which comes back to a loopback port (RFC 8252). The tokens, for `/api/v1` only, stay in the keychain; the page calls the hub through the app and never holds one. `src-tauri/src/hub.rs` is the hub's client. The hub is `https://app.spanwire.app`, or `SPANWIRE_HUB_URL` for a development hub.
- **The page sees one bridge**, `window.spanwireNative` (`src-tauri/src/bridge.js`): the stations and their sessions, `spanwire:local` and `spanwire:acp` events, and `request(station, action, args)` for the door's actions; `hub.signedIn`, `hub.signIn()`, `hub.signOut()`, `hub.request(method, path, body)`, `hub.stream(path, events, on, state)` (the hub's live streams under `/api/live`, in the shape of the web UI's `client/hub.ts`) and `spanwire:hub` events for the hub.

## Building

Needs Rust (`brew install rustup && rustup default stable`), Node and Xcode.

```sh
npm ci
npm run build                     # src-tauri/target/release/bundle/macos/Spanwire.app, unsigned
(cd src-tauri && cargo test)
npm run format:check && (cd src-tauri && cargo clippy --all-targets -- -D warnings)
```

## Testing the door locally

A station's door lets in only an app signed with the Team ID and app identifier it was built with. Released stations carry Spanwire's; until the Apple Developer account exists they carry none, and their door lets nobody in. To try the door with your own build:

1. In Xcode, Settings → Apple Accounts, sign in with your Apple ID. That gives a free Personal Team. Its Team ID: `defaults read com.apple.dt.Xcode IDEProvisioningTeamByIdentifier`. The first signed build creates an "Apple Development" certificate.
2. Build the app signed with it: `APPLE_SIGNING_IDENTITY="Apple Development: <you> (<id>)" npm run build` (`security find-identity -p codesigning -v` lists it). The app's identifier is `app.spanwire.native` (`src-tauri/tauri.conf.json`).
3. Build a station whose door expects it, from Spanwire/station's `station/` folder:

   ```sh
   M=github.com/Spanwire/station/station/internal/door
   CGO_ENABLED=1 go build -o /tmp/station-door -ldflags "-X $M.TeamID=<Team ID> -X $M.AppID=app.spanwire.native" ./cmd/station
   ```

4. Run it with a configuration of its own whose `boundary` is `local` (no `url`, no `token`, its own `dataDir`): `/tmp/station-door run --name door-test --config <file>`. Its log says `local door open … signed=true`, and the app shows it under "This Mac".
5. It installs a launchd service for its driven sessions; remove it afterwards: `launchctl bootout gui/$(id -u)/spanwire-station-sessions-door-test` and delete `~/Library/LaunchAgents/spanwire-station-sessions-door-test.plist`.

## Licence

AGPL-3.0-only ([LICENSE](LICENSE)). Contributions need the [CLA](CLA.md).
