#!/usr/bin/env bash
set -euo pipefail
release=b12969
work=$(mktemp -d)
trap 'rm -rf "$work"' EXIT
cd "$work"
curl -fsSL --retry 3 "https://github.com/ggml-org/llama.cpp/releases/download/${release}/llama-${release}-bin-ubuntu-cuda-12.8-x64.tar.gz" -o llama.tar.gz
curl -fsSL --retry 3 "https://github.com/ggml-org/llama.cpp/releases/download/${release}/cudart-llama-${release}-bin-ubuntu-cuda-12.8-x64.tar.gz" -o cudart.tar.gz
printf '%s\n' \
  'f99de6cc7da105eb0d2fecdde6d203f9f9a5aa8304fdeb2e2e08d7e4b290edc6  llama.tar.gz' \
  '0e17a31a933d76ab555ac1c825760a7d821759755048755f501f0495a0b6cabd  cudart.tar.gz' | sha256sum --check --strict
mkdir -p /opt/llama
tar -xzf llama.tar.gz --strip-components=1 -C /opt/llama
tar -xzf cudart.tar.gz --strip-components=1 -C /opt/llama
