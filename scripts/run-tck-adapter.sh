#!/usr/bin/env bash
set -euo pipefail

ROOT_DIR="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
export FYRE_TCK_DIR="${FYRE_TCK_DIR:-${ROOT_DIR}/../fyre-tck}"

if [[ ! -d "${FYRE_TCK_DIR}/fixtures" ]]; then
  echo "ERROR: FYRE_TCK_DIR fixtures not found at ${FYRE_TCK_DIR}/fixtures" >&2
  exit 1
fi

cd "${ROOT_DIR}"

echo "==> Running fyre-iced TCK conformance suite (FYRE_TCK_DIR=${FYRE_TCK_DIR})..."
cargo test -p fyre-iced --test tck_conformance -- --nocapture

echo "==> Running Layer-3 privacy-isolated capability crate schema tests..."
cargo test -p fyre-location -p fyre-motion -p fyre-notifications

echo "==> fyre-iced TCK adapter PASSED!"
