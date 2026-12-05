#!/bin/sh
# Provisions the Garage node for the quick start through its admin API: assigns the single-node layout,
# imports the S3 key from the environment, creates the `skills` bucket and grants the key access. Safe to
# run again. Runs in the `garage-init` Compose service, which has curl and jq-free POSIX tools only.
set -eu

API="${GARAGE_ADMIN_URL:-http://garage:3903}"
TOKEN="${GARAGE_ADMIN_TOKEN:?GARAGE_ADMIN_TOKEN must be set}"
BUCKET="${S3_BUCKET:-skills}"
KEY_ID="${S3_ACCESS_KEY_ID:?S3_ACCESS_KEY_ID must be set}"
KEY_SECRET="${S3_SECRET_ACCESS_KEY:?S3_SECRET_ACCESS_KEY must be set}"

# call METHOD PATH [JSON]: prints the response body; fails on HTTP errors.
call() {
  method=$1 path=$2 body=${3-}
  if [ -n "$body" ]; then
    curl -fsS -X "$method" "$API$path" -H "Authorization: Bearer $TOKEN" \
      -H 'Content-Type: application/json' --data "$body"
  else
    curl -fsS -X "$method" "$API$path" -H "Authorization: Bearer $TOKEN"
  fi
}

# Wait for the node to answer.
i=0
until call GET /v2/GetClusterStatus >/dev/null 2>&1; do
  i=$((i + 1))
  [ "$i" -lt 60 ] || { echo "Garage admin API did not answer at $API" >&2; exit 1; }
  sleep 1
done

# The JSON is pretty-printed; drop the whitespace so the patterns below match one line.
status=$(call GET /v2/GetClusterStatus | tr -d ' \n')
node_id=$(printf '%s' "$status" | sed -n 's/.*"nodes":\[{"id":"\([0-9a-f]*\)".*/\1/p')
version=$(printf '%s' "$status" | sed -n 's/.*"layoutVersion":\([0-9]*\).*/\1/p')
[ -n "$node_id" ] || { echo "could not read the node id from GetClusterStatus" >&2; exit 1; }

# Assign the layout once. A node with a role already has one.
if ! printf '%s' "$status" | grep -q '"role":{'; then
  call POST /v2/UpdateClusterLayout \
    "{\"roles\":[{\"id\":\"$node_id\",\"zone\":\"dc1\",\"capacity\":1073741824,\"tags\":[]}]}" >/dev/null
  call POST /v2/ApplyClusterLayout "{\"version\":$((version + 1))}" >/dev/null
fi

# Import the key once.
if ! call GET "/v2/GetKeyInfo?id=$KEY_ID" >/dev/null 2>&1; then
  call POST /v2/ImportKey \
    "{\"accessKeyId\":\"$KEY_ID\",\"secretAccessKey\":\"$KEY_SECRET\",\"name\":\"dev-app\"}" >/dev/null
fi

# Create the bucket once, then grant the key read, write and owner access.
if ! call GET "/v2/GetBucketInfo?globalAlias=$BUCKET" >/dev/null 2>&1; then
  call POST /v2/CreateBucket "{\"globalAlias\":\"$BUCKET\"}" >/dev/null
fi
bucket_id=$(call GET "/v2/GetBucketInfo?globalAlias=$BUCKET" | tr -d ' \n' | sed -n 's/.*"id":"\([0-9a-f]*\)".*/\1/p')
call POST /v2/AllowBucketKey \
  "{\"bucketId\":\"$bucket_id\",\"accessKeyId\":\"$KEY_ID\",\"permissions\":{\"read\":true,\"write\":true,\"owner\":true}}" >/dev/null

echo "Garage ready: bucket $BUCKET, key $KEY_ID"
