#!/bin/sh
# The next release tag, a patch bump of the highest vX.Y.Z among the tags on stdin: git tag | next-version.sh
set -eu
last=$(grep -E '^v[0-9]+\.[0-9]+\.[0-9]+$' | sort -V | tail -1 || true)
if [ -z "$last" ]; then
  echo v0.1.0
else
  echo "${last%.*}.$((${last##*.} + 1))"
fi
