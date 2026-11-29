#!/usr/bin/env bash
set -Eeuo pipefail

image="${SKAFFOLD_IMAGE:?Skaffold did not provide SKAFFOLD_IMAGE}"
image_repo="${image%:*}"

image_id="$(docker image inspect --format '{{.Id}}' "$image")"
image_id="${image_id#sha256:}"
if [[ ! "$image_id" =~ ^[[:xdigit:]]{64}$ ]]; then
  echo "Unexpected Docker image ID: $image_id" >&2
  exit 1
fi

image_with_id="${image_repo}:${image_id}"
echo "Loading ${image_with_id} into Minikube's containerd image store"
docker tag "$image" "$image_with_id"
minikube -p minikube image load --daemon "$image_with_id"

if ! minikube -p minikube image ls | grep -F "$image_with_id" >/dev/null; then
  echo "Image was not loaded into Minikube: $image_with_id" >&2
  exit 1
fi
