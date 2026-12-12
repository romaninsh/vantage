#!/bin/bash
# Creates the test bucket in the container started by start.sh. The mc
# client runs in a throwaway container that shares MinIO's network, so
# 127.0.0.1:9000 reaches MinIO on every platform.
set -e

CONTAINER_NAME="vantage-minio"
BUCKET="vantage-test"
ROOT_USER="vantage-local"
ROOT_PASSWORD="vantage-local-secret"

if ! docker ps -q -f name=$CONTAINER_NAME | grep -q .; then
    echo "Error: $CONTAINER_NAME is not running. Run ./start.sh first." >&2
    exit 1
fi

echo "Creating bucket $BUCKET..."
docker run --rm \
    --network container:$CONTAINER_NAME \
    -e MC_HOST_local="http://$ROOT_USER:$ROOT_PASSWORD@127.0.0.1:9000" \
    cgr.dev/chainguard/minio-client:latest \
    --config-dir /tmp/mc mb --ignore-existing local/$BUCKET
echo "  done."
