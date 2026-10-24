#!/usr/bin/env bash
# Assert that the release dependency graph excludes nono-sandbox-proxy `test-support`.
#
# Run by the ci.yml `test` job AND by the release.yml `release-graph-guard` job
# that every release build job `needs:` (plan 126.1-43, R3-A-IN-06): a tag push
# or workflow_dispatch release cannot build or sign without passing it.
#
# Phase 126.1 A-IN-04 / R2-A-WR-06: the nono-sandbox-proxy `test-support`
# feature compiles in a stub popeye endpoint and extra root trust. It is
# enabled only through nono-sandbox-cli [dev-dependencies]; a normal
# (release) dependency graph must never carry it, on ANY target (a
# `[target.'cfg(windows)'.dependencies]` edge is invisible to a
# host-only `cargo tree`) and under any non-test CLI feature set.
# `cargo tree` has no `--release`; `-e normal,build,features` excludes
# dev edges. Each run fails if the feature appears, and also if the
# proxy is missing from the graph (a vacuous pass).
#
# Test-only CLI features, deliberately NOT exercised by the feature-set
# run (crates/nono-cli/Cargo.toml [features]): `test-trust-overrides`
# and `layer-fault-injection` (D-30 fault hooks).
# Any other feature - including a future one that forwards
# `nono-proxy/test-support` - is enabled and therefore fails the guard.
#
# Requires: cargo, jq. Run from any directory inside the repository.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

check_graph() {
  local label="$1"; shift
  local graph
  graph="$(cargo tree -p nono-sandbox-cli -e normal,build,features -i nono-sandbox-proxy "$@")"
  echo "=== ${label} ==="
  echo "${graph}"
  if ! grep -q 'nono-sandbox-proxy' <<<"${graph}"; then
    echo "::error::[${label}] cargo tree did not resolve nono-sandbox-proxy; the guard went blind"
    exit 1
  fi
  if grep -q 'test-support' <<<"${graph}"; then
    echo "::error::[${label}] nono-sandbox-proxy test-support is enabled in the release dependency graph"
    exit 1
  fi
}

test_only='["default","test-trust-overrides","layer-fault-injection"]'
features="$(cargo metadata --no-deps --format-version 1 \
  | jq -r --argjson skip "${test_only}" \
    '.packages[] | select(.name == "nono-sandbox-cli") | .features | keys[] | select(. as $f | $skip | index($f) | not)' \
  | paste -sd, -)"
echo "non-test CLI features: ${features:-<none>}"
if [ -z "${features}" ]; then
  echo "::error::no non-test CLI features found; the feature enumeration went blind"
  exit 1
fi
check_graph "all targets, default features" --target all
check_graph "x86_64-pc-windows-msvc, default features" --target x86_64-pc-windows-msvc
check_graph "all targets, non-test feature set" --target all --features "${features}"
check_graph "x86_64-pc-windows-msvc, non-test feature set" --target x86_64-pc-windows-msvc --features "${features}"
