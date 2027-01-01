#!/usr/bin/env bash
# build_site.sh — stage the GitHub Pages site into site/.
#
# The hand-written pages (index/tutorial/docs + site.css) are copied as-is.
# The four long-form markdown docs are rendered to HTML so they read as pages
# rather than as raw text; pandoc is used when available, otherwise each doc
# is wrapped in a readable <pre> page so the links never 404.
#
# Usage: scripts/build_site.sh [outdir]   (default: site)
set -euo pipefail

REPO="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
OUT="${1:-$REPO/site}"

rm -rf "$OUT"
mkdir -p "$OUT"

cp "$REPO/docs/index.html" "$REPO/docs/tutorial.html" "$REPO/docs/docs.html" "$OUT/"
cp "$REPO/docs/site.css" "$OUT/"
cp "$REPO/README.md" "$REPO/LICENSE" "$OUT/"
touch "$OUT/.nojekyll"

# Markdown docs published as pages.
DOCS=(PROTOCOL FINDINGS CHAMS ESP_AIMBOT)

if command -v pandoc >/dev/null 2>&1; then
  for d in "${DOCS[@]}"; do
    pandoc "$REPO/docs/$d.md" \
      --from gfm --to html5 --standalone \
      --metadata "title=$d" \
      --css site.css \
      --output "$OUT/$d.html"
  done
  echo "site: rendered ${#DOCS[@]} docs with pandoc into $OUT"
else
  for d in "${DOCS[@]}"; do
    {
      cat <<HTML
<!doctype html>
<html lang="en">
<head>
<meta charset="utf-8">
<meta name="viewport" content="width=device-width, initial-scale=1">
<title>$d — cm-research</title>
<link rel="stylesheet" href="site.css">
</head>
<body>
<header class="site-header"><div class="wrap">
<a class="brand" href="index.html">cm-research</a>
<nav><a href="index.html">Overview</a><a href="tutorial.html">Tutorial</a><a href="docs.html">Docs</a></nav>
</div></header>
<main class="wrap"><h1>$d</h1><p class="muted">Rendered as plain text (pandoc was not available at build time).</p>
<pre class="doc-raw">
HTML
      sed -e 's/&/\&amp;/g' -e 's/</\&lt;/g' -e 's/>/\&gt;/g' "$REPO/docs/$d.md"
      cat <<'HTML'
</pre></main></body></html>
HTML
    } > "$OUT/$d.html"
  done
  echo "site: staged ${#DOCS[@]} docs as plain-text pages into $OUT (no pandoc)"
fi

echo "site staged in $OUT"
ls -1 "$OUT"
