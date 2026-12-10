#!/usr/bin/env bash
# Tags what origin/main holds as v<version> and pushes that tag alone.
set -euo pipefail

if [ "$#" -ne 1 ]; then
  echo "usage: $0 <version>" >&2
  exit 2
fi
version="$1"
tag="v$version"

# Work from the remote's current state, tags included, so the checks below
# see what is really published.
git fetch origin --tags

# Release only a version that main's manifest declares, so the tag and the
# crate cannot disagree. Only the [package] table is read.
declared="$(git show origin/main:Cargo.toml | awk '
  /^\[/ { in_package = ($0 == "[package]"); next }
  in_package && /^version[[:space:]]*=/ { gsub(/^[^"]*"|".*$/, ""); print; exit }
')"
if [ "$declared" != "$version" ]; then
  echo "refusing: origin/main's Cargo.toml has version \"$declared\", not \"$version\"" >&2
  exit 1
fi

# A tag is never moved or replaced: stop if it exists here or on origin.
if git rev-parse -q --verify "refs/tags/$tag" >/dev/null; then
  echo "refusing: tag $tag already exists locally" >&2
  exit 1
fi
if [ -n "$(git ls-remote --tags origin "refs/tags/$tag")" ]; then
  echo "refusing: tag $tag already exists on origin" >&2
  exit 1
fi

# Annotated tag on origin/main itself, not on whatever is checked out.
# Git signs it when tag.gpgSign is configured.
commit="$(git rev-parse origin/main)"
git tag -a "$tag" origin/main -m "Version $version"
echo "tagged $tag at $commit"

# Push the tag only, never a branch.
git push origin "refs/tags/$tag"
echo "pushed $tag to origin"
