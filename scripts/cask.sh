#!/bin/sh
# The Homebrew cask of one release, for Spanwire/homebrew-tap: cask.sh <version> <sha256 of the zip>
set -eu
cat <<CASK
# Written by Spanwire/native's release workflow. Do not edit.
cask "spanwire" do
  version "${1:?version}"
  sha256 "${2:?sha256}"

  url "https://github.com/Spanwire/native/releases/download/v#{version}/Spanwire_#{version}.zip"
  name "Spanwire"
  desc "Spanwire's app, with this Mac's stations"
  homepage "https://spanwire.app"

  depends_on macos: :tahoe

  app "Spanwire.app"
end
CASK
