#!/usr/bin/env bash
# Build the GitHub Pages site from site/index.html.
# site/index.html is a fragment (it is also published as a claude.ai artifact, which adds
# the document skeleton). This wraps it in a full document with meta tags and the favicon.
#   scripts/build-site.sh [out-dir]    # default: _site
set -euo pipefail
ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=${1:-_site}
URL=${SITE_URL:-https://aksh-b.github.io/sakofa/}
SRC="$ROOT/site/index.html"
DESC="Every new worktree starts already built. A drop-in for Rust's cargo that compiles each crate once and reuses it across agent worktrees, branches and clones. Five agents on bottom: 508 s with cargo, 4.3 s with sakofa."

mkdir -p "$OUT"
cp "$ROOT/assets/favicon.svg" "$ROOT/assets/social-card.png" "$OUT/"
split=$(grep -n -m1 '^<header' "$SRC" | cut -d: -f1)
{
  cat <<HEAD
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1, viewport-fit=cover">
<meta name="description" content="$DESC">
<link rel="icon" href="favicon.svg" type="image/svg+xml">
<link rel="canonical" href="$URL">
<meta property="og:type" content="website">
<meta property="og:title" content="sakofa: every new Rust worktree starts already built">
<meta property="og:description" content="$DESC">
<meta property="og:url" content="$URL">
<meta property="og:image" content="${URL}social-card.png">
<meta name="twitter:card" content="summary_large_image">
HEAD
  head -n $((split - 1)) "$SRC" | grep -v 'name="claude:'
  echo '</head>'
  echo '<body>'
  tail -n +"$split" "$SRC"
  echo '</body>'
  echo '</html>'
} > "$OUT/index.html"
echo "built $OUT/index.html"
