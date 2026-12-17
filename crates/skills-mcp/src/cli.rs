//! The command line: the options the binary takes and the subcommands it runs. Each option also reads
//! an environment variable, which is how the container and the Helm chart configure it.

use std::net::SocketAddr;
use std::path::PathBuf;

use clap::{Args, Parser, Subcommand, ValueEnum};
use skills_auth::oidc::OidcConfig;
use skills_core::Scope;

use crate::setup::non_empty;

#[derive(Parser)]
#[command(
    name = "skills-mcp",
    version,
    about = "Serve agent skills over MCP and HTTP"
)]
pub(crate) struct Cli {
    /// Postgres connection URL.
    #[arg(long, env = "DATABASE_URL", global = true, hide_env_values = true)]
    pub database_url: Option<String>,

    /// Connections each process keeps open to Postgres.
    #[arg(long, env = "DATABASE_POOL_SIZE", default_value_t = 8, global = true)]
    pub database_pool_size: u32,

    /// Seconds a request waits for a free Postgres connection before it fails.
    #[arg(
        long,
        env = "DATABASE_POOL_TIMEOUT_SECS",
        default_value_t = 5,
        global = true
    )]
    pub database_pool_timeout_secs: u64,

    #[command(flatten)]
    pub content: ContentOptions,

    #[command(subcommand)]
    pub command: Command,
}

/// Where file content is stored.
#[derive(Clone, Copy, PartialEq, Eq, ValueEnum)]
pub(crate) enum ContentBackend {
    /// An S3 bucket: AWS, or a compatible service such as Garage or MinIO.
    S3,
    /// A directory on the local filesystem, such as a mounted volume.
    Filesystem,
}

/// Storage for file content: an S3 bucket, or a directory.
#[derive(Args)]
pub(crate) struct ContentOptions {
    /// `filesystem` stores content in the directory set by `--content-dir`. `s3` stores it in the
    /// bucket set by `--s3-bucket`.
    #[arg(
        long = "content-backend",
        env = "CONTENT_BACKEND",
        value_enum,
        default_value = "filesystem",
        global = true
    )]
    pub backend: ContentBackend,
    /// Directory that holds skill file content when the backend is `filesystem`. It must be
    /// writable by the server's user, and it should be a persistent volume.
    #[arg(long, env = "CONTENT_DIR", global = true)]
    pub content_dir: Option<PathBuf>,
    #[command(flatten)]
    pub s3: S3Options,
}

/// Object storage for file content. Credentials come from `AWS_ACCESS_KEY_ID` and
/// `AWS_SECRET_ACCESS_KEY`, the AWS profile, or instance metadata.
#[derive(Args)]
pub(crate) struct S3Options {
    /// Bucket that holds skill file content.
    #[arg(long, env = "S3_BUCKET", global = true)]
    pub s3_bucket: Option<String>,
    /// Endpoint of an S3-compatible service, such as Garage or MinIO. Empty means AWS.
    #[arg(long, env = "S3_ENDPOINT", global = true)]
    pub s3_endpoint: Option<String>,
    /// Region name. Garage and most compatible services accept any name.
    #[arg(long, env = "S3_REGION", default_value = "us-east-1", global = true)]
    pub s3_region: String,
    /// Address buckets by path instead of subdomain. Set automatically when `--s3-endpoint` is set.
    #[arg(long, env = "S3_PATH_STYLE", global = true)]
    pub s3_path_style: bool,
    /// Longest one S3 request may take, in seconds.
    #[arg(
        long,
        env = "S3_REQUEST_TIMEOUT_SECS",
        default_value_t = 10,
        global = true
    )]
    pub s3_request_timeout_secs: u64,
    /// Retries for a failed S3 request, with exponential backoff. Only transient failures retry.
    #[arg(long, env = "S3_RETRIES", default_value_t = 2, global = true)]
    pub s3_retries: u32,
}

/// Options for the HTTP listeners.
#[derive(Args)]
pub(crate) struct HttpOptions {
    /// Address to listen on.
    #[arg(long, default_value = "127.0.0.1:8080")]
    pub bind: SocketAddr,
    /// Host names MCP clients may use in the `Host` header, such as `skills.example.com`.
    /// Repeat or comma-separate. Empty means loopback only when bound to loopback, and any host
    /// otherwise.
    #[arg(
        long = "allowed-host",
        env = "MCP_ALLOWED_HOSTS",
        value_delimiter = ','
    )]
    pub allowed_hosts: Vec<String>,
    #[command(flatten)]
    pub oidc: OidcOptions,
    /// Public address users open, such as `https://skills.example.com`. Browser sign-in and its
    /// session cookies need it. It must be an origin: no path, query or fragment.
    #[arg(long = "public-url", env = "AUTH_PUBLIC_URL")]
    pub public_url: Option<String>,
    /// Seconds a browser session lasts before the user signs in again.
    #[arg(
        long = "session-ttl-secs",
        env = "AUTH_SESSION_TTL_SECS",
        default_value_t = 43_200
    )]
    pub session_ttl_secs: u64,
    /// Base64 key of 32 bytes that encrypts the provider tokens stored for browser sessions. Required
    /// with `AUTH_OIDC_CLIENT_ID`. Generate one with `openssl rand -base64 32`.
    #[arg(
        long = "encryption-key",
        env = "AUTH_ENCRYPTION_KEY",
        hide_env_values = true
    )]
    pub encryption_key: Option<String>,
}

/// Trust in an OpenID Connect identity provider, so clients can send its JWT access tokens. Off
/// unless `--oidc-issuer` is set. API keys work either way.
#[derive(Args, Clone)]
pub(crate) struct OidcOptions {
    /// Issuer URL of the identity provider. Its tokens must name this in `iss`.
    #[arg(long = "oidc-issuer", env = "AUTH_OIDC_ISSUER")]
    pub issuer: Option<String>,
    /// Audience the server accepts. Tokens must list it in `aud`.
    #[arg(long = "oidc-audience", env = "AUTH_OIDC_AUDIENCE")]
    pub audience: Option<String>,
    /// JWKS URL. Empty means the `jwks_uri` from the issuer's discovery document.
    #[arg(long = "oidc-jwks-url", env = "AUTH_OIDC_JWKS_URL")]
    pub jwks_url: Option<String>,
    /// Claim that lists the token's scopes: a space-separated string or an array.
    #[arg(
        long = "oidc-scope-claim",
        env = "AUTH_OIDC_SCOPE_CLAIM",
        default_value = "scope"
    )]
    pub scope_claim: String,
    /// Scope value that grants `read`.
    #[arg(
        long = "oidc-read-scope",
        env = "AUTH_OIDC_READ_SCOPE",
        default_value = "skills:read"
    )]
    pub read_scope: String,
    /// Scope value that grants `write`.
    #[arg(
        long = "oidc-write-scope",
        env = "AUTH_OIDC_WRITE_SCOPE",
        default_value = "skills:write"
    )]
    pub write_scope: String,
    /// Scope value that grants `admin`: managing API keys. Default `skills:admin`.
    #[arg(
        long = "oidc-admin-scope",
        env = "AUTH_OIDC_ADMIN_SCOPE",
        default_value = "skills:admin"
    )]
    pub admin_scope: String,
    /// Client ID the web UI signs users in with. Unset means browser sign-in is off.
    #[arg(long = "oidc-client-id", env = "AUTH_OIDC_CLIENT_ID")]
    pub client_id: Option<String>,
    /// Client secret, if the provider's client is confidential. Leave unset for a public client.
    #[arg(
        long = "oidc-client-secret",
        env = "AUTH_OIDC_CLIENT_SECRET",
        hide_env_values = true
    )]
    pub client_secret: Option<String>,
}

impl OidcOptions {
    /// `None` when no issuer is set. An audience without an issuer is a mistake, so it is an error.
    pub(crate) fn config(&self) -> Result<Option<OidcConfig>, String> {
        let Some(issuer) = non_empty(self.issuer.clone()) else {
            return match non_empty(self.audience.clone()) {
                Some(_) => Err("AUTH_OIDC_AUDIENCE is set but AUTH_OIDC_ISSUER is not".into()),
                None => Ok(None),
            };
        };
        let audience = non_empty(self.audience.clone())
            .ok_or("AUTH_OIDC_AUDIENCE is required when AUTH_OIDC_ISSUER is set")?;
        Ok(Some(OidcConfig {
            issuer,
            audience,
            jwks_url: non_empty(self.jwks_url.clone()),
            scope_claim: self.scope_claim.clone(),
            read_scope: self.read_scope.clone(),
            write_scope: self.write_scope.clone(),
            admin_scope: self.admin_scope.clone(),
            client_id: non_empty(self.client_id.clone()),
            client_secret: non_empty(self.client_secret.clone()),
        }))
    }
}

#[derive(Subcommand)]
pub(crate) enum Command {
    /// Apply pending database migrations.
    Migrate,
    /// Delete S3 objects that no file references. Run it on a schedule, such as a nightly CronJob.
    GcContent {
        /// Keep unreferenced objects younger than this many seconds, in case a write is in progress.
        #[arg(long, default_value_t = 3600)]
        min_age_secs: u64,
    },
    /// Make the store match a directory of skills, such as a volume projected from ConfigMaps. Each
    /// directory holding a `SKILL.md` is a skill. Creates and updates skills, and with `--prune`
    /// deletes skills under the prefix that the directory no longer holds. Safe to re-run.
    Sync {
        /// Directory of skills to apply.
        #[arg(long, env = "SYNC_DIR")]
        dir: PathBuf,
        /// Store path the directory's skills live under, such as `acme`. Empty means the top.
        #[arg(long, env = "SYNC_PREFIX", default_value = "")]
        prefix: String,
        /// Delete skills under the prefix that the directory does not hold. A directory with no
        /// skills is refused, so an empty mount cannot empty the store.
        #[arg(long, env = "SYNC_PRUNE")]
        prune: bool,
    },
    /// Reconcile namespaced AgentSkill resources from the Kubernetes API.
    Controller {
        /// Seconds between complete resource snapshots.
        #[arg(long, env = "SKILLS_CONTROLLER_INTERVAL_SECS", default_value_t = 30)]
        interval_secs: u64,
    },
    /// Serve MCP over HTTP at `/mcp`.
    Serve(HttpOptions),
    /// Serve the management HTTP API (with Swagger UI at /docs), MCP at `/mcp`, and the web UI at `/`.
    Api {
        #[command(flatten)]
        http: HttpOptions,
        /// Do not serve the web UI at `/`.
        #[arg(long = "no-ui", env = "SKILLS_NO_UI")]
        no_ui: bool,
    },
    /// Print the OpenAPI document for the management API as JSON. Needs no database.
    Openapi,
    /// Manage the API keys that clients send as `Authorization: Bearer <key>`. Needs only the
    /// database, so run it before the first `serve` or `api`.
    Keys {
        #[command(subcommand)]
        command: KeysCommand,
    },
}

#[derive(Subcommand)]
pub(crate) enum KeysCommand {
    /// Create a key and print it. The key is shown only once: store it now.
    Create {
        /// Name for the client, such as `ci-deploy`. Letters, digits, `-`, `_` and `.`.
        #[arg(long)]
        name: String,
        /// Permission to grant. Repeat for several: `--scope read --scope write`.
        #[arg(long = "scope", value_enum, required = true)]
        scopes: Vec<ScopeArg>,
    },
    /// List keys, including revoked ones. Shows names and scopes, never the keys.
    List,
    /// Revoke a key by name. Its clients are refused from the next request.
    Revoke {
        /// Name the key was created with.
        name: String,
    },
}

#[derive(Clone, Copy, ValueEnum)]
pub(crate) enum ScopeArg {
    /// Read skills: list, get, download, and the MCP endpoint.
    Read,
    /// Create, change and delete skills.
    Write,
    /// Create, list and revoke API keys.
    Admin,
}

impl From<ScopeArg> for Scope {
    fn from(scope: ScopeArg) -> Self {
        match scope {
            ScopeArg::Read => Scope::Read,
            ScopeArg::Write => Scope::Write,
            ScopeArg::Admin => Scope::Admin,
        }
    }
}
