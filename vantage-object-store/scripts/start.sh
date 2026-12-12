#!/bin/bash
set -e

# Configuration. The root credentials are throwaway values for a local
# container; they guard nothing.
CONTAINER_NAME="vantage-minio"
PORT="9000"
# MinIO no longer publishes images to Docker Hub or quay.io; Chainguard's
# build is public and runs as a non-root user.
IMAGE="cgr.dev/chainguard/minio:latest"
ROOT_USER="vantage-local"
ROOT_PASSWORD="vantage-local-secret"

if ! docker info > /dev/null 2>&1; then
    echo "Error: Docker is not running. Please start Docker and try again." >&2
    exit 1
fi

if docker ps -q -f name=$CONTAINER_NAME | grep -q .; then
    echo "Stopping existing MinIO container..."
    docker stop $CONTAINER_NAME > /dev/null 2>&1 || true
fi

if docker ps -aq -f name=$CONTAINER_NAME | grep -q .; then
    echo "Removing existing MinIO container..."
    docker rm $CONTAINER_NAME > /dev/null 2>&1 || true
fi

if lsof -nP -iTCP:$PORT -sTCP:LISTEN > /dev/null 2>&1; then
    echo "Error: port $PORT is already in use." >&2
    exit 1
fi

echo "Starting MinIO..."
echo "Container: $CONTAINER_NAME"
echo "Port: $PORT"
echo "Image: $IMAGE"

# No volume: a fresh container starts with no buckets.
docker run -d \
    --name $CONTAINER_NAME \
    -p $PORT:9000 \
    -e MINIO_ROOT_USER=$ROOT_USER \
    -e MINIO_ROOT_PASSWORD=$ROOT_PASSWORD \
    $IMAGE server /tmp/data > /dev/null

echo "Waiting for MinIO to start..."
READY=false
for i in $(seq 1 30); do
    if curl -sf "http://localhost:$PORT/minio/health/ready" > /dev/null; then
        READY=true
        break
    fi
    sleep 1
done

if [ "$READY" != true ]; then
    echo "Error: MinIO did not become ready" >&2
    docker logs $CONTAINER_NAME
    exit 1
fi

echo "MinIO is running."
echo ""
echo "To create the test bucket:"
echo "  ./ingress.sh"
echo ""
echo "To run the live tests:"
echo "  export OBJECT_STORE_TEST_URL=http://localhost:$PORT/vantage-test"
echo "  export OBJECT_STORE_TEST_ACCESS_KEY=$ROOT_USER"
echo "  export OBJECT_STORE_TEST_SECRET_KEY=$ROOT_PASSWORD"
echo ""
echo "To stop: ./stop.sh"
