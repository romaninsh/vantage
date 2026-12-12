#!/bin/bash
set -e

CONTAINER_NAME="vantage-minio"

if docker ps -q -f name=$CONTAINER_NAME | grep -q .; then
    echo "Stopping container $CONTAINER_NAME..."
    docker stop $CONTAINER_NAME > /dev/null
fi

if docker ps -aq -f name=$CONTAINER_NAME | grep -q .; then
    echo "Removing container $CONTAINER_NAME..."
    docker rm $CONTAINER_NAME > /dev/null
fi

echo "MinIO stopped and removed."
