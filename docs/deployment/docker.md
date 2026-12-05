---
icon: lucide/container
---

# Docker

Run the published image with Docker, or start the whole stack with Compose. The image and its
configuration are described in [Deployment](index.md).

## Deploying with Docker

Run migrations once, then start the API:

```sh
docker run --rm -e DATABASE_URL="$DATABASE_URL" ghcr.io/<owner>/<repo>:1.2.3 migrate

docker run -d --name skills-api -p 127.0.0.1:8080:8080 \
  -e DATABASE_URL="$DATABASE_URL" \
  -v skills-content:/data \
  ghcr.io/<owner>/<repo>:1.2.3
```

File content goes to `/data` by default (`CONTENT_BACKEND=filesystem`, `CONTENT_DIR=/data`). The
`skills-content` named volume keeps it across restarts. To use a host directory instead, bind-mount it
with `-v /srv/skills:/data`; it must be writable by UID 65532.

Skills are created through the management API. Once the API is running, see [API](../skills/api.md) for the
endpoints.

## Verifying the image

The publish workflow signs each image with [Sigstore](https://www.sigstore.dev/) keyless signing. Check the
signature with [cosign](https://docs.sigstore.dev/cosign/installation/) before you run an image. The signer
must be this repository's publish workflow:

```sh
cosign verify \
  --certificate-identity-regexp '^https://github.com/exosomatic/skills-mcp/\.github/workflows/publish\.yml@refs/' \
  --certificate-oidc-issuer https://token.actions.githubusercontent.com \
  ghcr.io/exosomatic/skills-mcp:1.2.3
```

## Deploying with Compose

The quickest way to run the stack is one command. It starts Postgres and Garage (S3-compatible storage, set with `CONTENT_BACKEND=s3`), runs
migrations, creates an API key, then starts the API from the published image. You don't need to clone the repository:

```sh
curl -LO https://raw.githubusercontent.com/exosomatic/skills-mcp/main/compose.yaml && test -f .env || printf "POSTGRES_PASSWORD=%s\nS3_ACCESS_KEY_ID=GK%s\nS3_SECRET_ACCESS_KEY=%s\n" "$(openssl rand -hex 16)" "$(openssl rand -hex 12)" "$(openssl rand -hex 32)" > .env && docker compose run --rm migrate && KEY=$(docker compose run --rm --no-deps -T api keys create --name me --scope read --scope write) && docker compose up -d --wait && echo "API key: $KEY"
```

Run the command once, on the first install. To start the stack again later, run `docker compose up -d`. It keeps the same volumes and `.env`.

The first run writes a random Postgres password and S3 key to `.env` in the directory you ran it from.
`garage-init` creates the bucket and imports that key into Garage. Both steps repeat safely. Keep `.env` private: it holds the database password and the S3 secret. To use your own credentials, write `.env` before the first run. A database created with the earlier
`skills:skills` password needs `POSTGRES_PASSWORD=skills` in `.env`. `garage-init` imports a key only once, so a changed
key in `.env` needs a fresh volume (`docker compose down -v`).

The command creates an API key before it starts the API, which refuses requests without one. Keep the printed
key. To create another one later, run `docker compose run --rm --no-deps api keys create ...` and restart the API.

The API is then at <http://localhost:8080>, with Swagger UI at `/docs`. Stop it with
`docker compose down`, or `docker compose down -v` to also delete the data.

This setup is for local use and evaluation. It generates the Postgres password and S3 key in `.env`, publishes
the database port on loopback, and the API accepts the API key you create (see [Authentication](auth.md)). For a shared
environment, use a managed database, your own secrets, an identity provider, and a proxy that handles access
control.

To build the image from a clone instead, run `docker build -t skills-mcp .` and start the API with that
image, passing it the same `DATABASE_URL`, as in the Docker example above.
