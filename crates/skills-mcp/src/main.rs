//! `skills-mcp`: serves agent skills over MCP (Streamable HTTP) and a management API. Metadata is
//! stored in Postgres and file content in S3-compatible object storage, or in a local directory.

mod api;
mod auth;
mod cli;
mod controller;
mod setup;
mod sync;
mod telemetry;

use std::net::SocketAddr;
use std::process::ExitCode;
use std::sync::Arc;

use clap::Parser;
use rmcp::transport::streamable_http_server::StreamableHttpServerConfig;
use skills_core::Scope;
use skills_store::blob::MemoryBlobs;
use skills_store::{PgSkillStore, PoolOptions};

use crate::cli::{Cli, Command, KeysCommand};
use crate::setup::{
    boxed, build_sessions, connect_oidc, connect_store, http_state, require_credentials,
};

fn main() -> ExitCode {
    match run() {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::FAILURE
        }
    }
}

fn run() -> Result<(), Box<dyn std::error::Error>> {
    let cli = Cli::parse();
    // Held until the end of the run, so buffered telemetry is flushed on exit.
    let _telemetry = telemetry::init()?;
    if let Command::Openapi = cli.command {
        println!("{}", api::openapi_json());
        return Ok(());
    }
    let url = cli
        .database_url
        .ok_or("DATABASE_URL is not set (use --database-url or the environment)")?;
    // Pool timers and the store's I/O need a runtime, so one serves the whole run.
    let runtime = tokio::runtime::Runtime::new()?;
    let pool = PoolOptions {
        max_size: cli.database_pool_size,
        connection_timeout: std::time::Duration::from_secs(cli.database_pool_timeout_secs),
    };

    match cli.command {
        Command::Migrate => {
            let applied = skills_store::run_migrations(&url)?;
            println!("applied {applied} migration(s)");
        }
        Command::GcContent { min_age_secs } => {
            let store = runtime.block_on(connect_store(&url, &cli.content, pool))?;
            let deleted = runtime
                .block_on(
                    store.delete_unreferenced_content(std::time::Duration::from_secs(min_age_secs)),
                )
                .map_err(boxed)?;
            println!("deleted {deleted} unreferenced object(s)");
        }
        Command::Sync { dir, prefix, prune } => {
            let store = runtime.block_on(connect_store(&url, &cli.content, pool))?;
            let prefix = prefix.trim_matches('/');
            let files = sync::read_dir(&dir)?;
            // Checks every file before the first write.
            let desired = sync::plan(prefix, &files)?;
            let summary = runtime
                .block_on(sync::apply(&store, &desired, prefix, prune))
                .map_err(boxed)?;
            println!("{summary}");
        }
        Command::Controller { interval_secs } => {
            let store = runtime.block_on(connect_store(&url, &cli.content, pool))?;
            runtime.block_on(controller::run(
                store,
                std::time::Duration::from_secs(interval_secs),
            ))?;
        }
        Command::Serve(opts) => {
            let store = runtime.block_on(connect_store(&url, &cli.content, pool))?;
            let jwt = runtime.block_on(connect_oidc(&opts.oidc))?;
            runtime.block_on(require_credentials(&store, jwt.is_some()))?;
            let sessions = build_sessions(&store, &opts, jwt.clone())?;
            let (state, mcp_config, bind) =
                http_state(store, opts, jwt, sessions).map_err(boxed)?;
            runtime.block_on(run_mcp(bind, state, mcp_config))?;
        }
        Command::Api { http, no_ui } => {
            let store = runtime.block_on(connect_store(&url, &cli.content, pool))?;
            let jwt = runtime.block_on(connect_oidc(&http.oidc))?;
            runtime.block_on(require_credentials(&store, jwt.is_some()))?;
            let sessions = build_sessions(&store, &http, jwt.clone())?;
            let serve_ui = !no_ui;
            let (state, mcp_config, bind) =
                http_state(store, http, jwt, sessions).map_err(boxed)?;
            runtime.block_on(run_api(bind, state, mcp_config, serve_ui))?;
        }
        Command::Keys { command } => {
            // Keys are metadata only, so no content storage is needed. The in-memory store is never
            // read from or written to here.
            let store = runtime.block_on(PgSkillStore::connect_with(
                &url,
                Arc::new(MemoryBlobs::default()),
                pool,
            ))?;
            runtime.block_on(run_keys(&store, command))?;
        }
        Command::Openapi => unreachable!("handled above"),
    }
    Ok(())
}

async fn run_keys(
    store: &PgSkillStore,
    command: KeysCommand,
) -> Result<(), Box<dyn std::error::Error>> {
    match command {
        KeysCommand::Create { name, scopes } => {
            let scopes: Vec<Scope> = scopes.into_iter().map(Scope::from).collect();
            let key = store
                .create_api_key(&name, &scopes, "cli")
                .await
                .map_err(|e| boxed(Box::new(e)))?;
            let granted: Vec<&str> = scopes.iter().map(|s| s.as_str()).collect();
            eprintln!(
                "created key {name:?} with scope {}. Store it now; it cannot be shown again.",
                granted.join(", ")
            );
            println!("{key}");
        }
        KeysCommand::List => {
            let keys = store.list_api_keys().await.map_err(boxed)?;
            if keys.is_empty() {
                println!("no keys");
            }
            for key in keys {
                let scopes: Vec<&str> = key.scopes.iter().map(|s| s.as_str()).collect();
                let status = if key.revoked { "revoked" } else { "active" };
                println!("{}\t{}\t{status}", key.name, scopes.join(","));
            }
        }
        KeysCommand::Revoke { name } => {
            if store.revoke_api_key(&name).await.map_err(boxed)? {
                println!("revoked key {name:?}");
            } else {
                return Err(format!("no active key named {name:?}").into());
            }
        }
    }
    Ok(())
}

async fn run_api(
    bind: SocketAddr,
    state: api::AppState,
    mcp_config: StreamableHttpServerConfig,
    serve_ui: bool,
) -> std::io::Result<()> {
    let cancel = mcp_config.cancellation_token.clone();
    let (router, _) = api::router(state, mcp_config, serve_ui);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    let ui_note = if serve_ui { "UI at /" } else { "UI off" };
    tracing::info!(%bind, "API listening; {ui_note}, docs at /docs, MCP at /mcp");
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            // Ends open MCP streams, which would otherwise keep the server up.
            cancel.cancel();
        })
        .await
}

/// Resolves on Ctrl-C or SIGTERM, so `docker stop` ends the server promptly.
async fn shutdown_signal() {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
            Ok(mut sig) => {
                sig.recv().await;
            }
            Err(_) => std::future::pending::<()>().await,
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();
    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    tracing::info!("shutting down");
}

/// Serves MCP alone at `/mcp`.
async fn run_mcp(
    bind: SocketAddr,
    state: api::AppState,
    mcp_config: StreamableHttpServerConfig,
) -> std::io::Result<()> {
    let cancel = mcp_config.cancellation_token.clone();
    let router = api::mcp_router(state, mcp_config);
    let listener = tokio::net::TcpListener::bind(bind).await?;
    tracing::info!(%bind, "MCP listening at /mcp");
    axum::serve(listener, router)
        .with_graceful_shutdown(async move {
            shutdown_signal().await;
            cancel.cancel();
        })
        .await
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::*;
    use crate::cli::ContentBackend;
    use crate::setup::{clean_hosts, mcp_config, non_empty};

    #[test]
    fn cli_parses_subcommands() {
        assert!(Cli::try_parse_from(["skills-mcp", "--database-url", "x", "serve"]).is_ok());
        assert!(Cli::try_parse_from(["skills-mcp", "bogus"]).is_err());
    }

    #[test]
    fn empty_values_count_as_unset() {
        assert_eq!(non_empty(Some(String::new())), None);
        assert_eq!(non_empty(Some("  ".into())), None);
        assert_eq!(non_empty(Some("endpoint".into())), Some("endpoint".into()));
        assert_eq!(non_empty(None), None);
        assert!(clean_hosts(&[String::new(), " ".into()]).is_empty());
        assert_eq!(
            clean_hosts(&["a.example.com".into(), String::new()]),
            ["a.example.com"]
        );
    }

    #[test]
    fn mcp_is_stateless_so_replicas_share_no_sessions() {
        let config = mcp_config("127.0.0.1:8080".parse().unwrap(), &[]);
        assert!(!config.legacy_session_mode);
    }

    #[test]
    fn mcp_body_limit_matches_the_api() {
        let config = mcp_config("127.0.0.1:8080".parse().unwrap(), &[]);
        assert_eq!(config.max_request_body_bytes, api::MAX_BODY_BYTES);
    }

    #[test]
    fn content_defaults_to_filesystem_and_accepts_s3() {
        let cli = Cli::try_parse_from(["skills-mcp", "serve"]).unwrap();
        assert!(cli.content.backend == ContentBackend::Filesystem);
        let cli = Cli::try_parse_from([
            "skills-mcp",
            "--content-backend",
            "filesystem",
            "--content-dir",
            "/data",
            "serve",
        ])
        .unwrap();
        assert!(cli.content.backend == ContentBackend::Filesystem);
        assert_eq!(cli.content.content_dir, Some(PathBuf::from("/data")));
        assert!(Cli::try_parse_from(["skills-mcp", "--content-backend", "nfs", "serve"]).is_err());
    }

    #[test]
    fn allowed_hosts_are_comma_separated() {
        let cli = Cli::try_parse_from([
            "skills-mcp",
            "serve",
            "--allowed-host",
            "a.example.com,b.example.com",
        ])
        .unwrap();
        let Command::Serve(opts) = cli.command else {
            panic!("expected serve");
        };
        assert_eq!(opts.allowed_hosts, ["a.example.com", "b.example.com"]);
    }
}
