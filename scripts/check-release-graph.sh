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
# host-only `cargo tree`) and under any non-test feature set.
# `cargo tree` has no `--release`; `-e normal,build,features` excludes
# dev edges.
#
# Plan 126.1-53 (R4-A-IN-06): EVERY package release.yml builds with `-p` is
# checked, not only the CLI:
#   - nono-sandbox-cli: the proxy MUST be in the graph (absence means the
#     guard went blind) and must not carry `test-support`;
#   - nono-shell-broker: the proxy may be absent (no proxy dependency today),
#     the broker's own graph must be non-empty (it must name
#     nono-shell-broker itself, so this check cannot go blind), and no
#     nono-sandbox-proxy line may carry `test-support`.
# A package added to release.yml must be added to RELEASE_PACKAGES below.
#
# Test-only features, deliberately NOT exercised by the feature-set run:
# `test-trust-overrides` (CLI) and `layer-fault-injection` (CLI and broker,
# D-30 fault hooks). Any other feature - including a future one that
# forwards `nono-proxy/test-support` - is enabled and therefore fails the
# guard. The broker has no non-test feature today, so its feature-set run
# is skipped with a message; the CLI must have at least one.
#
# Requires: cargo, jq. Run from any directory inside the repository.
set -euo pipefail

cd "$(dirname "${BASH_SOURCE[0]}")/.."

# package:proxy-requirement (required = the proxy must be in the graph,
# optional = absence is fine but test-support is still forbidden).
RELEASE_PACKAGES=(
  "nono-sandbox-cli:required"
  "nono-shell-broker:optional"
)

check_graph_required() {
  local package="$1" label="$2"; shift 2
  local graph
  graph="$(cargo tree -p "${package}" -e normal,build,features -i nono-sandbox-proxy "$@")"
  echo "=== ${package}: ${label} ==="
  echo "${graph}"
  if ! grep -q 'nono-sandbox-proxy' <<<"${graph}"; then
    echo "::error::[${package}: ${label}] cargo tree did not resolve nono-sandbox-proxy; the guard went blind"
    exit 1
  fi
  if grep -q 'test-support' <<<"${graph}"; then
    echo "::error::[${package}: ${label}] nono-sandbox-proxy test-support is enabled in the release dependency graph"
    exit 1
  fi
}

check_graph_optional() {
  local package="$1" label="$2"; shift 2
  local graph
  graph="$(cargo tree -p "${package}" -e normal,build,features "$@")"
  echo "=== ${package}: ${label} ==="
  echo "${graph}"
  if ! grep -q "${package}" <<<"${graph}"; then
    echo "::error::[${package}: ${label}] cargo tree printed no graph for ${package}; the guard went blind"
    exit 1
  fi
  # One regex over the here-string, no pipe (R5-A-IN-02): under pipefail a
  # `grep | grep -q` pipeline could fail on SIGPIPE when the first grep's
  # output is large. `cargo tree` prints `nono-sandbox-proxy feature
  # "test-support"` on one line.
  if grep -qE 'nono-sandbox-proxy.*test-support' <<<"${graph}"; then
    echo "::error::[${package}: ${label}] nono-sandbox-proxy test-support is enabled in the release dependency graph"
    exit 1
  fi
}

test_only='["default","test-trust-overrides","layer-fault-injection"]'
metadata="$(cargo metadata --no-deps --format-version 1)"

for entry in "${RELEASE_PACKAGES[@]}"; do
  package="${entry%%:*}"
  requirement="${entry##*:}"
  check="check_graph_${requirement}"
  if ! jq -e --arg p "${package}" '.packages[] | select(.name == $p)' <<<"${metadata}" >/dev/null; then
    echo "::error::release package ${package} is not in the workspace metadata; the guard went blind"
    exit 1
  fi
  features="$(jq -r --arg p "${package}" --argjson skip "${test_only}" \
    '.packages[] | select(.name == $p) | .features | keys[] | select(. as $f | $skip | index($f) | not)' \
    <<<"${metadata}" | paste -sd, -)"
  echo "non-test ${package} features: ${features:-<none>}"
  "${check}" "${package}" "all targets, default features" --target all
  "${check}" "${package}" "x86_64-pc-windows-msvc, default features" --target x86_64-pc-windows-msvc
  if [ -n "${features}" ]; then
    "${check}" "${package}" "all targets, non-test feature set" --target all --features "${features}"
    "${check}" "${package}" "x86_64-pc-windows-msvc, non-test feature set" --target x86_64-pc-windows-msvc --features "${features}"
  elif [ "${requirement}" = "required" ]; then
    echo "::error::no non-test ${package} features found; the feature enumeration went blind"
    exit 1
  else
    echo "=== ${package}: no non-test features; the feature-set run equals the default run ==="
  fi
done
echo "release graph guard: OK (${#RELEASE_PACKAGES[@]} packages)"
