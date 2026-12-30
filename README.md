# Spanwire

Spanwire's apps: the web UI, bundled in a [Tauri](https://tauri.app) app, with this machine's stations reached straight through their local doors. macOS first, and the iPhone (below); Windows, Linux and Android later. Why, and what it may and may not do: ADR 0069 in Spanwire/spanwire.

- **The web UI is bundled.** The app shows only its own pages; any other address opens in the system browser, so no code from the hub sees a local station's data. `web/` holds the web UI's app build (Spanwire/web's `npm run build:native`) at the commit in `web/VERSION`; `scripts/web.sh <commit>` brings in another one.
- **This machine's stations** open a local door each (station ADR 0017): a Unix socket in `~/Library/Application Support/Spanwire/stations/` that lets in only Spanwire's signed app. `src-tauri/src/door.rs` is the door's client.
- **The app signs in to the hub** as a native OAuth client (Spanwire/spanwire ADR 0067, 0068): it registers itself once by dynamic client registration, then runs the authorization code flow with PKCE in the system browser, which comes back to a loopback port (RFC 8252). The tokens, for `/api/v1` only, stay in the keychain; the page calls the hub through the app and never holds one. `src-tauri/src/hub.rs` is the hub's client. The hub is `https://app.spanwire.app`, or `SPANWIRE_HUB_URL` for a development hub.
- **The page sees one bridge**, `window.spanwireNative` (`src-tauri/src/bridge.js`): the stations and their sessions, `spanwire:local` and `spanwire:acp` events, and `request(station, action, args)` for the door's actions; `hub.signedIn`, `hub.signIn()`, `hub.signOut()`, `hub.request(method, path, body)` (`/api/v1`, and `GET /version.json` without the token, so the page can say that the app and the deployed web UI differ), `hub.stream(path, events, on, state)` (the hub's live streams under `/api/live`, in the shape of the web UI's `client/hub.ts`), `hub.socket(path, on)` (the hub's ACP WebSocket, `/api/live/acp` only, which the app opens with its token: `send(text)` and `close()`) and `spanwire:hub` events for the hub.

## Installing

On a Mac with macOS 26 or later:

```sh
brew install --cask spanwire/tap/spanwire
brew upgrade --cask spanwire       # later
```

Delete an app you built yourself from Applications first: Homebrew doesn't overwrite it.

## The web UI's pin

`web/` follows Spanwire/web's main (Spanwire/spanwire#694). The workflow Web pin ([`pin.yml`](.github/workflows/pin.yml)) asks every 15 minutes (GitHub may start it later) for web's newest commit, builds it with `scripts/web.sh`, opens or refreshes one pull request from the branch `native-694-web-pin`, runs CI on it and merges it once green. A pin whose CI failed stays open and is tried again when `main` or web's `main` moves, or with `gh workflow run pin.yml`. GitHub stops a public repository's schedule after 60 days without activity.

Once: allow the workflow to open pull requests, under Settings → Actions → General → Workflow permissions → **Allow GitHub Actions to create and approve pull requests**, first in the organization, then in this repository. It needs no secret.

## Releasing

A deploy of the web UI releases both apps from the same web commit (Spanwire/spanwire ADR 0144). Nothing has to call this repository and no token is needed: the workflow Web deployed ([`web-deployed.yml`](.github/workflows/web-deployed.yml)) reads <https://app.spanwire.app/version.json> every 15 minutes (GitHub may start it later). When the deployed commit is not the one the latest release tag carries, it tags the newest commit on `main` whose `web/` is that commit with the next patch version and starts the Mac release and the TestFlight upload on the tag. `gh workflow run web-deployed.yml` asks at once.

It releases nothing while the site serves no `version.json` or `main` never pinned the deployed commit. It handles a deploy once: a release that waits for approval or failed, and a failed upload, are not started again. Re-run the failed run yourself. Both check `web/VERSION` against the site again when they run, so after a newer deploy the older tag's run refuses.

A tag `vX.Y.Z` on main pushed by hand still builds, signs, notarizes and publishes the app and updates the cask (`.github/workflows/release.yml`), with the same check. The app has its own version numbers, independent of the station's.

```sh
git tag -a v0.2.0 -m "<headline>" origin/main && git push origin v0.2.0
```

Once, before the first tag: in this repository under Settings → Environments, make `release`, limit it to tags `v*`, set yourself as required reviewer (a tag runs the workflow of the commit it names, so this is what guards the secrets), and add these secrets:

| Secret                                                  | What it is                                                                                                                                                       |
| ------------------------------------------------------- | ---------------------------------------------------------------------------------------------------------------------------------------------------------------- |
| `APPLE_CERTIFICATE`                                     | The "Developer ID Application" certificate of team `Z6DPG9H8FJ` with its private key: in Keychain Access, export it as `.p12`, then `base64 -i certificate.p12`. |
| `APPLE_CERTIFICATE_PASSWORD`                            | The password given at that export.                                                                                                                               |
| `APPLE_API_KEY_ID`, `APPLE_API_ISSUER`, `APPLE_API_KEY` | An App Store Connect API team key (Users and Access → Integrations): its Key ID, the Issuer ID and the content of the `.p8` file.                                |
| `HOMEBREW_TAP_SSH_KEY`                                  | The private half of a new key (`ssh-keygen -t ed25519 -N "" -f tap`); add `tap.pub` to Spanwire/homebrew-tap as a deploy key with write access.                  |

## Building

Needs Rust (`brew install rustup && rustup default stable`), Node and Xcode. Homebrew keeps `cargo` out of the PATH: `export PATH="$(brew --prefix rustup)/bin:$PATH"`.

```sh
npm ci
npm run build                     # src-tauri/target/release/bundle/macos/Spanwire.app, unsigned
(cd src-tauri && cargo test)
npm run format:check && (cd src-tauri && cargo clippy --all-targets -- -D warnings)
```

### On Linux

Rust from rustup (`curl https://sh.rustup.rs -sSf | sh`) and Node, then Debian/Ubuntu's build prerequisites:

```sh
sudo apt-get install -y libwebkit2gtk-4.1-dev build-essential libxdo-dev libssl-dev libayatana-appindicator3-dev librsvg2-dev libdbus-1-dev pkg-config
npm ci
npm run build:linux               # src-tauri/target/release/bundle/deb/*.deb
(cd src-tauri && cargo test)
```

CI builds only the .deb; the AppImage takes much longer to build: `npx tauri build --bundles appimage`. The tokens stay in the Secret Service (GNOME Keyring, KeePassXC); when none runs, sign-in says so plainly (hub.rs).

## Testing the door locally

A station's door lets in only an app signed with the Team ID and app identifier it was built with. Released stations (0.27.0 and later) let in an app signed by team `Z6DPG9H8FJ` as `app.spanwire.native` (station ADR 0057). To try the door with a build signed by another team:

1. In Xcode, Settings → Apple Accounts, sign in with your Apple ID. That gives a free Personal Team. Its Team ID: `defaults read com.apple.dt.Xcode IDEProvisioningTeamByIdentifier`. The first signed build creates an "Apple Development" certificate.
2. Build the app signed with it: `APPLE_SIGNING_IDENTITY="Apple Development: <you> (<id>)" npm run build` (`security find-identity -p codesigning -v` lists it). The app's identifier is `app.spanwire.native` (`src-tauri/tauri.conf.json`).
3. Build a station whose door expects it, from Spanwire/station's `station/` folder:

   ```sh
   M=github.com/Spanwire/station/station/internal/door
   CGO_ENABLED=1 go build -o /tmp/station-door -ldflags "-X $M.TeamID=<Team ID> -X $M.AppID=app.spanwire.native" ./cmd/station
   ```

4. Run it with a configuration of its own whose `boundary` is `local` (no `url`, no `token`, its own `dataDir`): `/tmp/station-door run --name door-test --config <file>`. Its log says `local door open … signed=true`, and the app shows it under "This Mac".
5. It installs a launchd service for its driven sessions; remove it afterwards: `launchctl bootout gui/$(id -u)/spanwire-station-sessions-door-test` and delete `~/Library/LaunchAgents/spanwire-station-sessions-door-test.plist`.

## The app on the iPhone

The same app runs on an iPhone, built from the same code (Spanwire/spanwire#464, #465). What only a computer has is left out there: no local stations (the page shows only what the hub may see, and no "This Mac"), no window buttons. It signs in through the iPhone's own sign-in sheet, which comes back to the app's address `app.spanwire.ios:/callback`, with PKCE as on the Mac; the tokens stay in the iPhone's keychain, on this device only (`kSecAttrAccessibleAfterFirstUnlockThisDeviceOnly`, never in a backup). The Xcode project is `src-tauri/gen/apple`; the app's identifier on the iPhone is `app.spanwire.ios` (`src-tauri/tauri.ios.conf.json`).

### Once: Xcode and Rust for the iPhone

1. Install Xcode from the Mac App Store and open it once. It asks to install more components: say yes, and tick **iOS** so the iPhone simulator comes with it (later: Xcode → Settings → Components → iOS).
2. In Terminal, accept Xcode's licence: `sudo xcodebuild -license accept`.
3. Rust, as for the Mac app above, then its iPhone targets: `rustup target add aarch64-apple-ios aarch64-apple-ios-sim`.
4. In this folder: `npm ci`.

### In the simulator

No Apple account needed: a simulator runs an unsigned app.

```sh
scripts/ios-simulator.sh build                     # build/ios-simulator/Spanwire.app
scripts/ios-simulator.sh run                       # builds it, starts an "iPhone 17" simulator and the app in it, against Spanwire's hub
scripts/ios-simulator.sh run http://localhost:3300 # the same against a development hub on this Mac
open -a Simulator                                  # shows the simulator's screen (it also runs without the window)
```

`SPANWIRE_SIMULATOR="iPhone 17 Pro"` picks another simulator (`xcrun simctl list devices available` lists them). `xcrun simctl io booted screenshot shot.png` takes a screenshot. The simulator keeps running until you quit it: `xcrun simctl shutdown all`.

`SPANWIRE_APPLE_PUSH=1` builds it with notifications through Apple (`src-tauri/src/push.rs`). The simulator gets no token from Apple without the team's entitlement, but shows what `xcrun simctl push` sends it once Spanwire may show notifications, also while the app is open, and a tap opens the path in its `url` in the page. `SPANWIRE_APPLE_PUSH=1 SPANWIRE_PUSH=1 scripts/ios-simulator.sh ui-test …` does that: it starts the app as if notifications had been turned on, allows them, and taps one with the app open (to `/tasks`) and one with it closed (to `/workspaces`). `SPANWIRE_PAGES=1` also shows the composer's image button, Tasks and Workspaces.

`scripts/ios-simulator.sh ui-test <hub URL> <Mailpit URL>` drives the app in the simulator (`src-tauri/gen/apple/UITests`): signs in through the sheet with the code it reads from Mailpit, opens a session, answers its permission question, sends a message, opens the side bar with a swipe and signs out, with a screenshot of each step in `build/ios-simulator/screenshots`. It needs a development hub with its test data (Spanwire/spanwire's contract stack with the web UI in front and a fake station; Spanwire/spanwire#465 says how) and empties the simulator's keychain first. It runs on this Mac only, not in CI.

### On your iPhone

The app is signed for your Apple team, and Xcode does the signing itself. With the paid Apple Developer Program the app stays installed; with a free Apple ID ("Personal Team") it works too, but stops opening after 7 days until you install it again.

Once:

1. Xcode → Settings → Apple Accounts → **+**, and sign in with your Apple ID.
2. Your Team ID: in the same window select your team, or for the paid programme see [developer.apple.com/account](https://developer.apple.com/account) → Membership details. It is ten letters and digits; for a Personal Team, `defaults read com.apple.dt.Xcode IDEProvisioningTeamByIdentifier` shows it too.
3. Connect the iPhone with a cable, unlock it, and tap **Trust** when it asks about this Mac.
4. On the iPhone: Settings → Privacy & Security → **Developer Mode** on (it restarts). The switch appears once the iPhone is paired with a Mac with Xcode; if it doesn't, `xcrun devicectl list devices` shows the iPhone's identifier, `xcrun devicectl manage pair --device <identifier>` pairs it, and Settings has to be opened anew.

Then, every time:

```sh
SPANWIRE_APPLE_TEAM=<your Team ID> scripts/ios-device.sh
```

It builds the app, signs it, installs it on the connected iPhone and starts it, against Spanwire's hub (`scripts/ios-device.sh <hub URL>` for another one the iPhone can reach; `localhost` is the iPhone itself, not this Mac). The first build asks for your Mac's password to let `codesign` use the new certificate in your keychain: choose **Always Allow**. With a free Apple ID the iPhone first refuses to open an app from an unknown developer: Settings → General → VPN & Device Management → your Apple ID → **Trust**. More than one iPhone connected: `SPANWIRE_DEVICE=<name or identifier>`.

### TestFlight

The workflow [`testflight.yml`](.github/workflows/testflight.yml) builds the iPhone app for the App Store on one of GitHub's macOS runners, with notifications through Apple (production), and can send it to TestFlight. It builds the page in `web/` as pinned here, and uploads only when that is the deployed one.

Once, in Apple's and GitHub's settings:

1. An **App Store Connect API team key with the role Admin**, made by the Account Holder or an Admin in [App Store Connect](https://appstoreconnect.apple.com) under Users and Access → Integrations → App Store Connect API → Team Keys. Admin because the workflow signs with Apple's cloud-managed distribution certificate, which [requires it](https://developer.apple.com/help/account/certificates/cloud-managed-certificates/). The `.p8` file can be downloaded only once.
2. In this repository under Settings → Environments, an environment `testflight` with **Deployment branches and tags** limited to the branch `main` and tags `v*`, and the owner as **Required reviewers** (leave **Prevent self-review** off if the owner starts the workflow), so that every run waits for the owner's approval before it gets the secrets. Protecting `main` with a required review is a second line of defence. In the environment go three secrets and one variable. Not in the repository's own Actions secrets: those every workflow on every branch can read, and this key is an Admin's.

   | Name               | Kind     | What it is                                                                                              |
   | ------------------ | -------- | ------------------------------------------------------------------------------------------------------- |
   | `APPLE_API_KEY_ID` | secret   | the key's Key ID                                                                                        |
   | `APPLE_API_ISSUER` | secret   | the Issuer ID shown above the list of keys                                                              |
   | `APPLE_API_KEY`    | secret   | the whole content of the `.p8` file                                                                     |
   | `APPLE_TEAM_ID`    | variable | the Team ID, at [developer.apple.com/account](https://developer.apple.com/account) → Membership details |

3. Before the first upload, an app record in App Store Connect for the identifier `app.spanwire.ios`.

A new deploy of the web UI starts it on the release's tag (Releasing). By hand, start it from `main` under Actions → TestFlight → **Run workflow**, or with `gh workflow run testflight.yml`. Without `upload` it only builds, signs and checks the `.ipa`; `gh workflow run testflight.yml -f upload=true` (or the tick box) also sends it to TestFlight. The build number is the run's number and attempt (`12.1`); the version is the tag's on a release's tag, else the one in `src-tauri/tauri.conf.json`.

## Licence

AGPL-3.0-only ([LICENSE](LICENSE)). Contributions need the [CLA](CLA.md).
