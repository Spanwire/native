#!/bin/sh
# The app's version from a release tag: v1.2.3 gives 1.2.3. Anything else, prereleases too, is refused.
set -eu
tag=${1-}
# A case pattern sees the whole string, line breaks too; grep would take one good line among bad ones.
case $tag in
  v*[!0-9.]* | *..* | *.) ;;
  v[0-9]*.[0-9]*.[0-9]*)
    case ${tag#v} in
      *.*.*.*) ;;
      *) echo "${tag#v}"; exit 0 ;;
    esac
    ;;
esac
echo "not a release tag (vX.Y.Z): $tag" >&2
exit 1
