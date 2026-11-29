#!/usr/bin/env bash
set -euo pipefail

image=${1:-felipeoperti/fastgpu-workspace:latest}
volume=$(docker volume create)
container=
cleanup() {
    if [[ -n "$container" ]]; then docker rm -f "$container" >/dev/null; fi
    docker volume rm "$volume" >/dev/null
}
trap cleanup EXIT

version=$(sed -n 's/^version = "\(.*\)"/\1/p' Cargo.toml)
[[ "$(docker run --rm --entrypoint fastgpu "$image" --version)" == "fastgpu version $version" ]]
container=$(docker run -d --network none \
    --mount "type=volume,src=$volume,dst=/workspace" \
    --env 'PUBLIC_KEY=ssh-ed25519 smoke-test' "$image")
for attempt in {1..30}; do
    if docker exec "$container" test -f /run/gpu/ready; then break; fi
    if [[ "$(docker inspect --format '{{.State.Running}}' "$container")" != true ]]; then
        docker logs "$container"
        exit 1
    fi
    sleep 1
done
docker exec "$container" bash -ec '
    test -f /run/gpu/ready
    test "$(readlink -f /home/gpu)" = /workspace/.gpu/home
    test -d /home/gpu/.cache
    for directory in progetti checkpoints datasets; do
        test ! -e "/home/gpu/$directory"
    done
    test -x /opt/llama/llama-server
    command -v ollama >/dev/null
    command -v sshd >/dev/null
'
echo 'Workspace image version and startup verified'
