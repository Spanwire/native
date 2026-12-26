#!/usr/bin/env bash
# The app in the iPhone simulator, unsigned (Spanwire/spanwire#465).
#
#   scripts/ios-simulator.sh build              the app for the simulator: build/ios-simulator/Spanwire.app
#   scripts/ios-simulator.sh run [hub URL]      and starts it in a simulator, against that hub (default: Spanwire's)
#   scripts/ios-simulator.sh ui-test <hub URL> <Mailpit URL>
#                                               drives it there (src-tauri/gen/apple/UITests) against a development hub
#                                               with its test data; screenshots in build/ios-simulator/screenshots;
#                                               SPANWIRE_STAY_SIGNED_IN=1 stops before signing out;
#                                               SPANWIRE_RESTART_HUB="<command>" also puts the app in the background
#                                               for a minute and runs the command (it stops and starts the hub) once
#                                               the app is back: the conversation must come back as it was;
#                                               SPANWIRE_PAGES=1 also opens the composer's image button, Tasks and
#                                               Workspaces; SPANWIRE_PUSH=1 (with SPANWIRE_APPLE_PUSH=1) also sends
#                                               notifications with `xcrun simctl push` and taps them, with the app
#                                               open and closed
#
# It builds the Rust library itself and then the Xcode project in src-tauri/gen/apple, which skips Tauri's own Rust
# step (SPANWIRE_RUST_BUILT). So it needs no running `tauri ios build`, which wants a simulator runtime of exactly the
# SDK's version, and no signing: a simulator runs an unsigned app. SPANWIRE_SIMULATOR names the simulator (default:
# "iPhone 17"). SPANWIRE_APPLE_PUSH=1 builds it with notifications through Apple (src-tauri/src/push.rs): the simulator
# has no APNs token without the entitlement, but shows and taps what `xcrun simctl push` sends it.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/build/ios-simulator"
target=aarch64-apple-ios-sim

rust() {
  # The deployment target of the Xcode project (tauri.conf.json: bundle.iOS.minimumSystemVersion), and the bundled pages
  # rather than a development server, as `tauri build` gives them (custom-protocol).
  local features=tauri/custom-protocol
  if [ -n "${SPANWIRE_APPLE_PUSH:-}" ]; then features="$features,apple-push"; fi
  (cd "$root/src-tauri" && IPHONEOS_DEPLOYMENT_TARGET=18.0 cargo build --lib --target "$target" --features "$features")
  # The Xcode project bundles the folder assets, empty and so not in git: a fresh clone has none.
  mkdir -p "$root/src-tauri/gen/apple/assets"
  mkdir -p "$root/src-tauri/gen/apple/Externals/arm64/debug"
  cp "$root/src-tauri/target/$target/debug/libspanwire_lib.a" "$root/src-tauri/gen/apple/Externals/arm64/debug/libapp.a"
}

build() {
  rust
  xcodebuild -quiet \
    -project "$root/src-tauri/gen/apple/spanwire.xcodeproj" \
    -scheme spanwire_iOS \
    -sdk iphonesimulator \
    -configuration debug \
    -arch arm64 \
    -derivedDataPath "$out/derived" \
    CODE_SIGNING_ALLOWED=NO \
    SPANWIRE_RUST_BUILT=1 \
    build
  rm -rf "$out/Spanwire.app"
  cp -R "$out/derived/Build/Products/debug-iphonesimulator/Spanwire.app" "$out/Spanwire.app"
  echo "$out/Spanwire.app"
}

# The simulator's id, booted.
simulator() {
  local name="${SPANWIRE_SIMULATOR:-iPhone 17}"
  local device
  device="$(xcrun simctl list devices available | grep -F "    $name (" | head -1 | sed -E 's/.*\(([0-9A-F-]{36})\).*/\1/')"
  [ -n "$device" ] || { echo "no simulator named $name" >&2; exit 1; }
  xcrun simctl boot "$device" 2>/dev/null || true
  echo "$device"
}

run() {
  local hub="${1:-}"
  local device
  device="$(simulator)"
  # Headless: `xcrun simctl io <device> screenshot <file>` shows it; Simulator.app, where Xcode has it, opens a window.
  xcrun simctl install "$device" "$out/Spanwire.app"
  xcrun simctl terminate "$device" app.spanwire.ios 2>/dev/null || true
  if [ -n "$hub" ]; then
    SIMCTL_CHILD_SPANWIRE_HUB_URL="$hub" xcrun simctl launch "$device" app.spanwire.ios
  else
    xcrun simctl launch "$device" app.spanwire.ios
  fi
}

ui_test() {
  local device
  device="$(simulator)"
  rust
  # Signed out to begin with: the simulator's own keychain, where the app keeps its tokens, emptied.
  xcrun simctl keychain "$device" reset
  rm -rf "$out/screenshots" "$out/ui-test.xcresult"
  mkdir -p "$out/screenshots"
  local restart="" status=0
  if [ -n "${SPANWIRE_RESTART_HUB:-}" ]; then
    # Once the test is back from the background (its screenshot), the hub stops and starts while the test waits.
    (
      until [ -e "$out/screenshots/12-back-from-the-background.png" ]; do sleep 1; done
      eval "$SPANWIRE_RESTART_HUB"
    ) &
    restart=$!
  fi
  local pushing=""
  if [ -n "${SPANWIRE_PUSH:-}" ]; then
    # A tap on a notification starts the app from springboard, not from the test: the hub's address for every app.
    xcrun simctl spawn "$device" launchctl setenv SPANWIRE_HUB_URL "$1"
    # When the test is ready for each (its screenshot), a notification as the hub sends one, with a path to open.
    (
      # Notifications turned on before, as the app remembers it (push.rs), in the data folder of the app as installed now.
      until [ -e "$out/screenshots/18-before-a-start-with-push-on.png" ]; do sleep 1; done
      memory="$(xcrun simctl get_app_container "$device" app.spanwire.ios data)/Library/Application Support/app.spanwire.ios"
      mkdir -p "$memory" && printf en >"$memory/push-apple" && touch "$out/screenshots/push-on"
      for step in "20-before-the-first-notification /tasks" "23-app-closed /workspaces"; do
        set -- $step
        until [ -e "$out/screenshots/$1.png" ]; do sleep 1; done
        printf '{"aps":{"alert":{"title":"Spanwire","body":"A session needs you. It asks for permission."},"sound":"default"},"url":"%s"}' "$2" >"$out/notification.json"
        xcrun simctl push "$device" app.spanwire.ios "$out/notification.json"
      done
    ) &
    pushing=$!
  fi
  # TEST_RUNNER_ variables reach the tests without the prefix; the simulator shares this Mac's file system.
  TEST_RUNNER_SPANWIRE_HUB_URL="$1" TEST_RUNNER_SPANWIRE_MAILPIT_URL="$2" TEST_RUNNER_SPANWIRE_SCREENSHOTS="$out/screenshots" \
    TEST_RUNNER_SPANWIRE_STAY_SIGNED_IN="${SPANWIRE_STAY_SIGNED_IN:-}" TEST_RUNNER_SPANWIRE_RECONNECT="${SPANWIRE_RESTART_HUB:+1}" \
    TEST_RUNNER_SPANWIRE_PAGES="${SPANWIRE_PAGES:-}" TEST_RUNNER_SPANWIRE_PUSH="${SPANWIRE_PUSH:-}" \
    xcodebuild -quiet \
    -project "$root/src-tauri/gen/apple/spanwire.xcodeproj" \
    -scheme spanwire_iOS \
    -configuration debug \
    -destination "id=$device" \
    -derivedDataPath "$out/derived" \
    -resultBundlePath "$out/ui-test.xcresult" \
    CODE_SIGN_IDENTITY=- \
    SPANWIRE_RUST_BUILT=1 \
    test || status=$?
  for job in $restart $pushing; do
    kill "$job" 2>/dev/null || true
  done
  if [ -n "$pushing" ]; then xcrun simctl spawn "$device" launchctl unsetenv SPANWIRE_HUB_URL; fi
  return "$status"
}

case "${1:-}" in
  build) build ;;
  run) build && run "${2:-}" ;;
  ui-test) ui_test "${2:?hub URL}" "${3:?Mailpit URL}" ;;
  *) sed -n '2,13p' "$0" >&2; exit 2 ;;
esac
