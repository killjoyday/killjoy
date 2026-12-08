#!/usr/bin/env bash
# Packages plugins/killjoy for the two AI app directories (docs/plugins.md):
#
#   <out>/killjoy-openai/      OpenAI's package as a folder: the manifest, the
#   <out>/killjoy-openai.zip   MCP file, the skills, and the icons from
#                              design/icons/export, which plugins/killjoy
#                              doesn't carry; no dotfiles and no README (it
#                              names Claude). Upload the ZIP; point a local
#                              marketplace at the folder to test.
#   <out>/killjoy-claude/      only the files Claude reads, with no images, as
#                              Anthropic's directory reads plugins/killjoy.
#
# <out> is target/plugins unless given as the first argument.
set -euo pipefail

root="$(cd "$(dirname "${BASH_SOURCE[0]}")/.." && pwd)"
src="$root/plugins/killjoy"
out="$(mkdir -p "${1:-$root/target/plugins}" && cd "${1:-$root/target/plugins}" && pwd)"

rm -rf "$out/killjoy-claude" "$out/killjoy-openai" "$out/killjoy-openai.zip"

mkdir "$out/killjoy-claude"
cp -R "$src/.claude-plugin" "$src/.mcp.json" "$src/README.md" "$src/skills" "$out/killjoy-claude/"
images="$(find "$src" "$out/killjoy-claude" -type f \( -iname '*.png' -o -iname '*.jpg' -o -iname '*.jpeg' \
  -o -iname '*.gif' -o -iname '*.webp' -o -iname '*.svg' -o -iname '*.ico' -o -iname '*.woff*' -o -iname '*.ttf' \))"
if [[ -n "$images" ]]; then
  echo "plugins/killjoy and the Claude bundle must carry no images or fonts:" >&2
  echo "$images" >&2
  exit 1
fi

mkdir -p "$out/killjoy-openai/assets"
cp -R "$src/plugin.json" "$src/mcp.json" "$src/skills" "$out/killjoy-openai/"
cp "$root/design/icons/export/plugin-logo-512.png" "$out/killjoy-openai/assets/logo.png"
cp "$root/design/icons/export/plugin-composer-128.png" "$out/killjoy-openai/assets/composer-icon.png"
(cd "$out/killjoy-openai" && zip -q -r -X "$out/killjoy-openai.zip" . -x '.*' -x '*/.*')

echo "wrote $out/killjoy-openai.zip"
unzip -Z1 "$out/killjoy-openai.zip" | sed 's/^/  /'
echo "wrote $out/killjoy-claude/"
(cd "$out/killjoy-claude" && find . -type f | sort | sed 's|^\./|  |')
