#!/usr/bin/env bash
# Packages plugins/killjoy for the two AI app directories (docs/plugins.md):
#
#   <out>/killjoy-openai.zip   for OpenAI's plugin portal: everything except
#                              dotfiles and the README, which names Claude
#   <out>/killjoy-claude/      for Anthropic's directory: only the files Claude
#                              reads, and no images, which its automated review
#                              refuses. Publish this tree as it is.
#
# <out> is target/plugins unless given as the first argument.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
src="$root/plugins/killjoy"
out="$(mkdir -p "${1:-$root/target/plugins}" && cd "${1:-$root/target/plugins}" && pwd)"

rm -rf "$out/killjoy-claude" "$out/killjoy-openai.zip"

mkdir "$out/killjoy-claude"
cp -R "$src/.claude-plugin" "$src/.mcp.json" "$src/README.md" "$src/skills" "$out/killjoy-claude/"
images="$(find "$out/killjoy-claude" -type f \( -iname '*.png' -o -iname '*.jpg' -o -iname '*.jpeg' \
  -o -iname '*.gif' -o -iname '*.webp' -o -iname '*.svg' -o -iname '*.ico' -o -iname '*.woff*' -o -iname '*.ttf' \))"
if [[ -n "$images" ]]; then
  echo "The Claude bundle must carry no images or fonts:" >&2
  echo "$images" >&2
  exit 1
fi

(cd "$src" && zip -q -r -X "$out/killjoy-openai.zip" . -x '.*' -x '*/.*' -x README.md)

echo "wrote $out/killjoy-openai.zip"
unzip -Z1 "$out/killjoy-openai.zip" | sed 's/^/  /'
echo "wrote $out/killjoy-claude/"
(cd "$out/killjoy-claude" && find . -type f | sort | sed 's|^\./|  |')
