#!/usr/bin/env bash
# Build the cage LD_PRELOAD helper that enables touchpad tap-to-click on the
# Metis login screen. Usage: build-greeter-input.sh OUTPUT.so
set -euo pipefail

SCRIPT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")" && pwd)"
WORKSPACE="$(cd "$SCRIPT_DIR/.." && pwd)"
SRC="$WORKSPACE/metis-greeter/preload/greeter_input.c"
OUT="${1:?usage: build-greeter-input.sh OUTPUT.so}"

if [[ ! -f "$SRC" ]]; then
  echo "ERROR: missing $SRC" >&2
  exit 1
fi
if ! command -v cc >/dev/null 2>&1; then
  echo "ERROR: cc is required to build the login-screen input helper" >&2
  exit 1
fi
if ! pkg-config --exists libinput; then
  echo "ERROR: libinput development files are required (libinput-dev / libinput)" >&2
  exit 1
fi

mkdir -p "$(dirname "$OUT")"
# Headers only: cage already loads libinput, and the helper resolves symbols
# with dlsym so the greeter can inherit LD_PRELOAD safely.
# shellcheck disable=SC2046
cc -shared -fPIC -O2 -Wall -Wextra -Werror -fstack-protector-strong \
  -Wl,-z,relro,-z,now -Wl,-z,defs \
  -o "$OUT" "$SRC" $(pkg-config --cflags libinput)
chmod 755 "$OUT"
