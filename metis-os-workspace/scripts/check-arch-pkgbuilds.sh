#!/usr/bin/env bash
# Fail when packaging/arch/PKGBUILD and metis-desktop-git/PKGBUILD drift apart
# (depends, optdepends, makedepends, backup, built binaries). AUR PKGBUILDs must
# be standalone files, so the lists are duplicated on purpose.
set -euo pipefail

ROOT="$(cd "$(dirname "$0")/.." && pwd)"
RELEASE="$ROOT/packaging/arch/PKGBUILD"
GIT="$ROOT/packaging/arch/metis-desktop-git/PKGBUILD"

for f in "$RELEASE" "$GIT"; do
  [[ -f "$f" ]] || { echo "error: missing $f" >&2; exit 1; }
done

dump() {
  # Subshell: PKGBUILDs are plain bash (arrays + functions), nothing runs on source.
  (
    # shellcheck disable=SC1090
    source "$1"
    local name
    for name in depends optdepends makedepends backup _metis_bins; do
      local -n arr="$name"
      printf '%s=%s\n' "$name" "$(printf '%s|' "${arr[@]}")"
    done
  )
}

if ! diff -u <(dump "$RELEASE") <(dump "$GIT"); then
  echo "error: Arch PKGBUILDs differ (see diff above); update both files." >&2
  exit 1
fi
echo "ok: Arch PKGBUILD lists match"
