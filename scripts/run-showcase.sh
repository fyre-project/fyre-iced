#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
cd "$ROOT_DIR"

usage() {
  cat <<'EOF'
Usage: ./scripts/run-showcase.sh [COMMAND] [ARGS...]

Commands:
  test                 Run the full workspace Cargo conformance test suite
  build                Build the workspace in debug mode
  clippy               Run strict Clippy across all workspace targets (-D warnings)
  check                Run headless 16-route showcase + fyre_starter verification
  run [FLAGS...]       Launch the interactive Fyre Iced showcase (supports --route /path, --inspector)
  --route <PATH> ...   Shorthand for `run --route <PATH> ...`
EOF
}

CMD="${1:-run}"
case "$CMD" in
  test)
    cargo test --workspace
    ;;
  build)
    cargo build --workspace --all-targets
    ;;
  clippy)
    cargo clippy --workspace --all-targets -- -D warnings
    ;;
  check)
    cargo run -p fyre-iced --example fyre_starter -- --check
    cargo run -p fyre-showcase-app --bin fyre-iced -- --check
    ;;
  run)
    shift || true
    cargo run -p fyre-showcase-app --bin fyre-iced -- "$@"
    ;;
  --route*|--inspector|--check|--headless|--bench)
    cargo run -p fyre-showcase-app --bin fyre-iced -- "$@"
    ;;
  -h|--help|help)
    usage
    ;;
  *)
    echo "Unknown command: $CMD" >&2
    usage >&2
    exit 1
    ;;
esac
