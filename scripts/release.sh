#!/usr/bin/env bash
# release.sh — build every artifact and stage a distributable release package.
#
# Usage:
#   scripts/release.sh [--version X.Y.Z] [--allow-dirty]
#
# Produces, under dist/:
#   cm-research-<version>.tar.gz   the package (binaries + launcher + docs + license)
#   cm-research-<version>.tar.gz.sha256
#   cm-research-<version>/         the staged tree that went into the tarball
#
# The version defaults to the latest git tag, else 0.0.0-dev+<short sha>.
set -euo pipefail

export PATH="$HOME/.cargo/bin:$PATH"
REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
DIST="$REPO/dist"

VERSION=""
ALLOW_DIRTY=0
while [[ $# -gt 0 ]]; do
  case "$1" in
    --version) VERSION="${2:?--version needs a value}"; shift 2 ;;
    --allow-dirty) ALLOW_DIRTY=1; shift ;;
    *) echo "unknown argument: $1" >&2; exit 2 ;;
  esac
done

cd "$REPO"

sha="$(git rev-parse --short HEAD 2>/dev/null || echo unknown)"
if [[ -z "$VERSION" ]]; then
  VERSION="$(git describe --tags --abbrev=0 2>/dev/null || true)"
  [[ -z "$VERSION" ]] && VERSION="0.0.0-dev+$sha"
fi

if [[ "$ALLOW_DIRTY" != "1" ]] && [[ -n "$(git status --porcelain --untracked-files=no)" ]]; then
  echo "error: working tree has uncommitted changes; commit them or pass --allow-dirty" >&2
  exit 1
fi

echo "==> building all crates (release)"
make build

ARTIFACTS=(
  "target/release/cmread:cmread"
  "chams/target/release/libcmchams.so:libcmchams.so"
  "cmaim/target/release/cmaim:cmaim"
  "cmaim/target/release/cmaim-settings:cmaim-settings"
)
for entry in "${ARTIFACTS[@]}"; do
  src="${entry%%:*}"
  if [[ ! -f "$src" ]]; then
    echo "error: missing build artifact $src" >&2
    exit 1
  fi
done

STAGE="$DIST/cm-research-$VERSION"
rm -rf "$STAGE"
mkdir -p "$STAGE/bin" "$STAGE/docs" "$STAGE/scripts"

echo "==> staging $STAGE"
for entry in "${ARTIFACTS[@]}"; do
  src="${entry%%:*}"
  name="${entry##*:}"
  install -m 0755 "$src" "$STAGE/bin/$name"
done
install -m 0755 "$REPO/scripts/cm.sh" "$STAGE/scripts/cm.sh"
cp "$REPO/README.md" "$STAGE/README.md"
cp "$REPO/LICENSE" "$STAGE/LICENSE"
for doc in "$REPO"/docs/*.md; do
  [[ -f "$doc" ]] && cp "$doc" "$STAGE/docs/"
done

cat > "$STAGE/VERSION" <<EOF
version: $VERSION
commit: $(git rev-parse HEAD 2>/dev/null || echo unknown)
built:  $(date -u +%Y-%m-%dT%H:%M:%SZ)
EOF

TARBALL="$DIST/cm-research-$VERSION.tar.gz"
echo "==> packaging $TARBALL"
tar -C "$DIST" -czf "$TARBALL" "cm-research-$VERSION"
( cd "$DIST" && sha256sum "cm-research-$VERSION.tar.gz" > "cm-research-$VERSION.tar.gz.sha256" )

echo
echo "release $VERSION staged:"
ls -lh "$TARBALL" "$TARBALL.sha256" | awk '{print "  " $9 "  " $5}'
echo "  sha256: $(cut -d' ' -f1 "$TARBALL.sha256")"
