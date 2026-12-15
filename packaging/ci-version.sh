#!/usr/bin/env bash
# Version used for CI artifact names and GitHub releases.
# A push to test or dev publishes the next pre-release (v0.6.1-rc1, v0.6.1-rc2, ...).
# A pre-release tag is accepted only when its commit is on test or dev and not on main.
set -euo pipefail

CARGO_VERSION="$(grep -m1 '^version' Cargo.toml | cut -d'"' -f2)"

# True when the commit is contained in that branch. A missing branch is not an error.
commit_on() {
  local branch="$1"
  git fetch --quiet origin "+refs/heads/${branch}:refs/remotes/origin/${branch}" 2>/dev/null || return 1
  git merge-base --is-ancestor "${GITHUB_SHA}" "origin/${branch}" || return 1
  return 0
}

if [[ "${GITHUB_REF:-}" == refs/tags/v* ]]; then
  if [[ "$GITHUB_REF_NAME" != "v$CARGO_VERSION" && "$GITHUB_REF_NAME" != "v$CARGO_VERSION-"* ]]; then
    echo "::error::Tag $GITHUB_REF_NAME does not match the version in Cargo.toml ($CARGO_VERSION)"
    exit 1
  fi
  if [[ "$GITHUB_REF_NAME" == "v$CARGO_VERSION-"* ]]; then
    if [[ "$(git rev-parse --is-shallow-repository)" == "true" ]]; then
      git fetch --unshallow --quiet
    fi
    on_side_branch=0
    if commit_on test && ! commit_on main; then
      on_side_branch=1
    fi
    if commit_on dev && ! commit_on main; then
      on_side_branch=1
    fi
    if [[ "$on_side_branch" == 0 ]]; then
      echo "::error::Pre-release $GITHUB_REF_NAME must point at a commit on test or dev (not main)"
      exit 1
    fi
  fi
  VERSION="${GITHUB_REF_NAME#v}"
elif [[ "${GITHUB_REF_NAME:-}" == "test" || "${GITHUB_REF_NAME:-}" == "dev" ]]; then
  git fetch --tags --force --quiet origin
  existing=""
  existing_n=0
  while read -r tag; do
    [[ -z "$tag" ]] && continue
    n="${tag##*-rc}"
    [[ "$n" =~ ^[0-9]+$ ]] || continue
    if (( n > existing_n )); then
      existing="$tag"
      existing_n=$n
    fi
  done < <(git tag -l "v${CARGO_VERSION}-rc*" --points-at HEAD)
  if [[ -n "$existing" ]]; then
    VERSION="${existing#v}"
  else
    next=1
    while read -r tag; do
      [[ -z "$tag" ]] && continue
      n="${tag##*-rc}"
      [[ "$n" =~ ^[0-9]+$ ]] || continue
      if (( n >= next )); then
        next=$((n + 1))
      fi
    done < <(git tag -l "v${CARGO_VERSION}-rc*")
    VERSION="${CARGO_VERSION}-rc${next}"
  fi
else
  VERSION="${CARGO_VERSION}-dev"
fi

# 0.6.1 -> 60199, 0.6.1-rc2 -> 60102. The stable code stays above every rc of that version.
# 0.6.0 was published as 600, which is still lower than these.
IFS=. read -r MA MI PA <<< "${CARGO_VERSION%%-*}"
BASE=$((MA * 1000000 + MI * 10000 + PA * 100))
case "$VERSION" in
  *-rc[0-9]*)
    RC="${VERSION##*-rc}"
    if (( RC < 1 || RC > 98 )); then
      echo "::error::RC number in $VERSION must be from 1 to 98"
      exit 1
    fi
    VERSION_CODE=$((BASE + RC))
    ;;
  *)
    VERSION_CODE=$((BASE + 99))
    ;;
esac

echo "VERSION=$VERSION"
echo "VERSION_CODE=$VERSION_CODE"
if [[ -n "${GITHUB_ENV:-}" ]]; then
  {
    echo "VERSION=$VERSION"
    echo "VERSION_CODE=$VERSION_CODE"
    # Compiled into the program (src/update.rs), so an rc build knows it is an rc when looking for updates
    echo "GIT_MIRROR_VERSION=$VERSION"
  } >> "$GITHUB_ENV"
fi
