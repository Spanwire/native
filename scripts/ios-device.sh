#!/usr/bin/env bash
# The app on an iPhone connected to this Mac (Spanwire/spanwire#465): builds it, signs it for your Apple team and installs it.
#
#   SPANWIRE_APPLE_TEAM=<Team ID> scripts/ios-device.sh              builds, signs and installs it
#   SPANWIRE_APPLE_TEAM=<Team ID> scripts/ios-device.sh <hub URL>    and starts it against that hub (default: Spanwire's)
#
# SPANWIRE_APPLE_TEAM is the ten-character Team ID of your Apple Developer team, or of the free "Personal Team" Xcode makes for an Apple
# ID (the README says where to find it). Signing is automatic: Xcode makes the certificate and the provisioning profile for the app's
# identifier, app.spanwire.ios, and registers the phone with the team, which is why it needs your Apple ID signed in to Xcode once.
# SPANWIRE_DEVICE picks a phone by name or identifier when more than one is connected. SPANWIRE_APPLE_PUSH=1 builds it with notifications
# through Apple (src-tauri/src/push.rs), which needs a paid team: a free Personal Team can't sign the aps-environment entitlement.
#
# It builds the Rust library itself, as scripts/ios-simulator.sh does, then the Xcode project in src-tauri/gen/apple for a device.
set -euo pipefail

root="$(cd "$(dirname "$0")/.." && pwd)"
out="$root/build/ios-device"
target=aarch64-apple-ios
team="${SPANWIRE_APPLE_TEAM:?set SPANWIRE_APPLE_TEAM to your Apple team ID (README: The app on your iPhone)}"
features=tauri/custom-protocol
entitlements=spanwire_iOS/spanwire_iOS.entitlements
if [ -n "${SPANWIRE_APPLE_PUSH:-}" ]; then
  features="$features,apple-push"
  entitlements=spanwire_iOS/spanwire_iOS.push.entitlements
fi

# The phone's UDID, which xcodebuild and devicectl both take: the one physical iPhone connected (simulators are listed too), or the one SPANWIRE_DEVICE names.
device() {
  local json
  json="$(mktemp)"
  xcrun devicectl list devices --quiet --json-output "$json" >/dev/null
  /usr/bin/python3 - "$json" "${SPANWIRE_DEVICE:-}" <<'PY'
import json, sys
devices = json.load(open(sys.argv[1]))["result"]["devices"]
wanted = sys.argv[2]
def get(d, old, new):
    return d.get(old) or d.get("properties", {}).get(new, {})
phones = []
for d in devices:
    hardware, connection, props = get(d, "hardwareProperties", "hardware"), get(d, "connectionProperties", "connection"), get(d, "deviceProperties", "device")
    if hardware.get("reality") != "physical" or hardware.get("platform") != "iOS":
        continue
    if wanted and wanted not in (props.get("name"), d.get("identifier"), hardware.get("udid")):
        continue
    if connection.get("pairingState") == "paired" and connection.get("tunnelState") != "unavailable":
        phones.append(hardware.get("udid") or d["identifier"])
if len(phones) != 1:
    sys.exit(f"found {len(phones)} connected iPhones: connect one by cable (or set SPANWIRE_DEVICE), unlock it and trust this Mac")
print(phones[0])
PY
  rm -f "$json"
}

# The Rust library, optimized, with the bundled pages (custom-protocol), where the Xcode project links it for a release build.
rust() {
  rustup target add "$target" >/dev/null
  (cd "$root/src-tauri" && IPHONEOS_DEPLOYMENT_TARGET=18.0 cargo build --lib --release --target "$target" --features "$features")
  # The Xcode project bundles the folder assets, empty and so not in git: a fresh clone has none.
  mkdir -p "$root/src-tauri/gen/apple/assets"
  mkdir -p "$root/src-tauri/gen/apple/Externals/arm64/release"
  cp "$root/src-tauri/target/$target/release/libspanwire_lib.a" "$root/src-tauri/gen/apple/Externals/arm64/release/libapp.a"
}

# Builds for the one phone, not for any iPhone: Xcode registers a phone with the team only when the build names it.
build() {
  xcodebuild -quiet \
    -project "$root/src-tauri/gen/apple/spanwire.xcodeproj" \
    -scheme spanwire_iOS \
    -destination "id=$id" \
    -configuration release \
    -derivedDataPath "$out/derived" \
    -allowProvisioningUpdates \
    -allowProvisioningDeviceRegistration \
    DEVELOPMENT_TEAM="$team" \
    CODE_SIGN_STYLE=Automatic \
    CODE_SIGN_ENTITLEMENTS="$entitlements" \
    CODE_SIGN_IDENTITY="Apple Development" \
    SPANWIRE_RUST_BUILT=1 \
    build
}

id="$(device)"
rust
build
app="$out/derived/Build/Products/release-iphoneos/Spanwire.app"
xcrun devicectl device install app --device "$id" "$app"
if [ -n "${1:-}" ]; then
  xcrun devicectl device process launch --device "$id" --terminate-existing \
    --environment-variables "{\"SPANWIRE_HUB_URL\": \"$1\"}" app.spanwire.ios
else
  xcrun devicectl device process launch --device "$id" --terminate-existing app.spanwire.ios
fi
