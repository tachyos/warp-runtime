#!/usr/bin/env bash
set -euo pipefail
# Read-only capability snapshot for Warp activation planning.
# Never prints environment variables, credentials, or private paths.
node_id="${WARP_NODE_ID:-$(scutil --get ComputerName 2>/dev/null || hostname)}"
arch="$(uname -m)"
os="$(uname -s)"
printf '{\n'
node_id_json=$(printf '%s' "$node_id" | sed 's/\\/\\\\/g; s/"/\\"/g')
printf '  "node_id": "%s",\n' "$node_id_json"
printf '  "os": "%s",\n' "$os"
printf '  "architecture": "%s",\n' "$arch"
printf '  "accelerators": ['
first=1
if command -v system_profiler >/dev/null 2>&1 && system_profiler SPDisplaysDataType 2>/dev/null | grep -q 'Metal'; then
  printf '"metal"'; first=0
fi
if command -v nvidia-smi >/dev/null 2>&1; then
  [ "$first" -eq 0 ] && printf ','
  printf '"cuda"'; first=0
fi
printf '],\n'
printf '  "cuda": {'
if [ -x /usr/local/cuda/bin/nvcc ]; then
  version="$(/usr/local/cuda/bin/nvcc --version 2>/dev/null | awk -F'release ' '/release/{print $2}' | awk -F, 'NR==1{print $1}')"
  printf '"nvcc_path": "/usr/local/cuda/bin/nvcc", "version": "%s"' "$version"
else
  printf '"nvcc_path": null, "version": null'
fi
printf '}\n}\n'
