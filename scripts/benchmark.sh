#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

echo "==> 1. Building Release workspace (0 compiler warnings)..."
RUSTFLAGS="-D warnings" cargo build --release --workspace --all-targets

BIN="$ROOT_DIR/target/release/fyre-iced"
STARTER="$ROOT_DIR/target/release/examples/fyre_starter"

if [[ ! -x "$BIN" ]]; then
  echo "ERROR: Release showcase binary not found at $BIN" >&2
  exit 1
fi
if [[ ! -x "$STARTER" ]]; then
  echo "ERROR: Release starter binary not found at $STARTER" >&2
  exit 1
fi

SIZE_BYTES=$(wc -c < "$BIN" | tr -d ' ')
SIZE_KB=$((SIZE_BYTES / 1024))
echo "==> Release showcase binary: $BIN (${SIZE_KB} KiB)"

echo "==> 2. Running Release performance benchmark (--bench)..."
"$BIN" --bench

echo "==> 3. Running Release 16-route headless check (--check) & starter check..."
"$BIN" --check
"$STARTER" --check

echo "==> 4. Privacy Isolation Audit (SPEC.md §8.4 — cargo tree & dynamic linkage)..."
for pkg in fyre-bridge fyre-iced fyre-showcase-kit fyre-showcase-app; do
  if cargo tree -p "$pkg" | grep -E "fyre-location|fyre-motion|fyre-notifications" >/dev/null; then
    echo "ERROR: Privacy isolation violation! $pkg depends on a Layer-3 opt-in privacy crate!" >&2
    exit 1
  fi
done
echo "  [OK] cargo tree: 0 Layer-3 privacy crates in fyre-bridge, fyre-iced, fyre-showcase-kit, fyre-showcase-app"

if command -v otool >/dev/null 2>&1; then
  for target_bin in "$BIN" "$STARTER"; do
    if otool -L "$target_bin" | grep -E "CoreLocation|CoreMotion|UserNotifications|AVFoundation|Contacts|Photos" >/dev/null; then
      echo "ERROR: Privacy framework leak detected via otool -L in $target_bin!" >&2
      otool -L "$target_bin" >&2
      exit 1
    fi
  done
  echo "  [OK] otool -L: 0 restricted privacy frameworks linked in Release binaries"
elif command -v ldd >/dev/null 2>&1; then
  for target_bin in "$BIN" "$STARTER"; do
    if ldd "$target_bin" | grep -E "libgeoclue|libnotify" >/dev/null; then
      echo "ERROR: Privacy library leak detected via ldd in $target_bin!" >&2
      exit 1
    fi
  done
  echo "  [OK] ldd: 0 restricted privacy libraries linked in Release binaries"
fi

echo "==> 5. Debug-Only DevTools & Overlay Symbol Audit (SPEC.md §11.4 — nm)..."
if command -v nm >/dev/null 2>&1; then
  for target_bin in "$BIN" "$STARTER"; do
    if nm "$target_bin" 2>/dev/null | grep -E "FyreDiagnosticsOverlay|FyreNodeHighlightOverlay|DevToolsServer|DevToolsSecurityGuard|devtools_guard|start_devtools" >/dev/null; then
      echo "ERROR: Debug-only DevTools/overlay symbols leaked into Release binary $target_bin!" >&2
      nm "$target_bin" | grep -E "FyreDiagnosticsOverlay|FyreNodeHighlightOverlay|DevToolsServer|DevToolsSecurityGuard|devtools_guard|start_devtools" >&2
      exit 1
    fi
  done
  echo "  [OK] nm: 0 DEBUG-only DevTools / overlay / devtools_guard symbols in Release binaries"
fi

echo "==> ALL Release build, benchmark, privacy isolation, and symbol audits PASSED!"
