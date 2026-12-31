#!/bin/sh
# Fetch the web-platform-tests mathml/ suite used by tests/wpt_corpus.rs.
# The harness is skipped when sandbox/wpt/mathml is absent, so this is optional.
set -eu
ROOT=$(cd "$(dirname "$0")/../../.." && pwd)
WPT="$ROOT/sandbox/wpt"
if [ -d "$WPT/mathml" ]; then
    echo "$WPT/mathml already exists" >&2
    exit 0
fi
mkdir -p "$ROOT/sandbox"
git clone --depth 1 --filter=blob:none --sparse \
    https://github.com/web-platform-tests/wpt.git "$WPT"
cd "$WPT"
git sparse-checkout set mathml
echo "note: cloned latest; harness was last validated against 5f8cfdc18b18b1619c9fe431eab72f2831823327" >&2
