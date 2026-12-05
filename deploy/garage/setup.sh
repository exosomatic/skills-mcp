#!/usr/bin/env bash
# Prepares a Garage node from deploy/garage/garage.toml for local development and CI: assigns the
# node a layout, creates the `skills` bucket, a second bucket for the integration tests, and imports
# the dev access key. Safe to run again. The tests sweep their bucket for garbage, so the test
# bucket must not hold anything else.
#
# GARAGE_EXEC is the command prefix that runs the garage CLI in the container. The default is the
# compose container name; CI names its own container "garage" and sets GARAGE_EXEC to match.
set -euo pipefail

BUCKET="${S3_BUCKET:-skills}"
TEST_BUCKET="${TEST_S3_BUCKET:-skills-test}"
KEY_ID="${S3_ACCESS_KEY_ID:-GK0123456789abcdef01234567}"
KEY_SECRET="${S3_SECRET_ACCESS_KEY:-0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef}"
EXEC="${GARAGE_EXEC:-docker exec skills-garage}"

garage() {
  # shellcheck disable=SC2086
  $EXEC /garage -c /etc/garage.toml "$@"
}

# Wait for the node to answer.
for _ in $(seq 1 30); do
  if garage status >/dev/null 2>&1; then break; fi
  sleep 1
done

node_id=$(garage node id -q | cut -d@ -f1)
# `layout show` prints shortened node IDs, so match on the first 16 characters.
if ! garage layout show | grep -q "${node_id:0:16}"; then
  garage layout assign -z dc1 -c 1G "$node_id"
  garage layout apply --version "$(( $(garage layout show | sed -n 's/.*Current cluster layout version: *\([0-9]*\).*/\1/p') + 1 ))"
fi

# The key must exist before a bucket can grant it access.
if ! garage key info "$KEY_ID" >/dev/null 2>&1; then
  garage key import --yes -n dev-app "$KEY_ID" "$KEY_SECRET"
fi

for bucket in "$BUCKET" "$TEST_BUCKET"; do
  if ! garage bucket info "$bucket" >/dev/null 2>&1; then
    garage bucket create "$bucket"
  fi
  garage bucket allow --read --write --owner "$bucket" --key "$KEY_ID" >/dev/null
done

echo "Garage ready: buckets $BUCKET and $TEST_BUCKET, key $KEY_ID"
