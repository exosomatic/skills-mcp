//! Polls the namespaced AgentSkill CRD and reconciles each object as an independent source.

use std::collections::BTreeSet;
use std::time::Duration;

use reqwest::header::{AUTHORIZATION, HeaderMap, HeaderValue};
use serde::Deserialize;
use skills_core::{BoxError, DeclarativeSkill, SkillFile, SkillReconciler};
use skills_store::PgSkillStore;

const SOURCE_PREFIX: &str = "kubernetes:";

#[derive(Deserialize)]
struct ResourceList {
    #[serde(default)]
    items: Vec<Resource>,
}

#[derive(Deserialize)]
struct Resource {
    metadata: Metadata,
    spec: Spec,
}

#[derive(Deserialize)]
struct Metadata {
    uid: String,
}

#[derive(Deserialize)]
struct Spec {
    path: String,
    #[serde(default)]
    editable: bool,
    files: Vec<SourceFile>,
}

#[derive(Deserialize)]
struct SourceFile {
    path: String,
    content: String,
    #[serde(default)]
    encoding: String,
}

fn kubernetes_client() -> Result<(reqwest::Client, String), Box<dyn std::error::Error>> {
    let host = std::env::var("KUBERNETES_SERVICE_HOST")?;
    let port = std::env::var("KUBERNETES_SERVICE_PORT_HTTPS")
        .or_else(|_| std::env::var("KUBERNETES_SERVICE_PORT"))
        .unwrap_or_else(|_| "443".into());
    let root = std::fs::read("/var/run/secrets/kubernetes.io/serviceaccount/ca.crt")?;
    let cert = reqwest::Certificate::from_pem(&root)?;
    let token = std::fs::read_to_string("/var/run/secrets/kubernetes.io/serviceaccount/token")?;
    let mut auth = HeaderValue::from_str(&format!("Bearer {}", token.trim()))?;
    auth.set_sensitive(true);
    let mut headers = HeaderMap::new();
    headers.insert(AUTHORIZATION, auth);
    let client = reqwest::Client::builder()
        .add_root_certificate(cert)
        .default_headers(headers)
        .timeout(Duration::from_secs(15))
        .build()?;
    Ok((client, format!("https://{host}:{port}")))
}

async fn one_pass(
    store: &PgSkillStore,
    client: &reqwest::Client,
    api: &str,
) -> Result<(), BoxError> {
    let response = client
        .get(format!("{api}/apis/skills-mcp.io/v1alpha1/agentskills"))
        .send()
        .await?
        .error_for_status()?;
    let listed: ResourceList = response.json().await?;
    let mut items = listed.items;
    items.sort_by_key(|resource| {
        !resource
            .spec
            .files
            .iter()
            .any(|file| file.path == "SKILL.md")
    });
    let mut seen = BTreeSet::new();
    for resource in items {
        let source = format!("{SOURCE_PREFIX}{}", resource.metadata.uid);
        let files = resource
            .spec
            .files
            .into_iter()
            .map(|file| {
                let content = match file.encoding.as_str() {
                    "" | "utf8" => file.content.into_bytes(),
                    "base64" => base64::Engine::decode(
                        &base64::engine::general_purpose::STANDARD,
                        file.content,
                    )?,
                    other => return Err(format!("unsupported file encoding {other:?}").into()),
                };
                Ok(SkillFile::new(file.path, content))
            })
            .collect::<Result<Vec<_>, BoxError>>()?;
        store
            .reconcile_source(
                &source,
                vec![DeclarativeSkill {
                    path: resource.spec.path,
                    editable: resource.spec.editable,
                    files,
                }],
            )
            .await?;
        seen.insert(source);
    }

    for source in store.list_sources(SOURCE_PREFIX).await? {
        if !seen.contains(&source) {
            store.reconcile_source(&source, Vec::new()).await?;
            tracing::info!(%source, "removed skill source no longer present in Kubernetes");
        }
    }
    Ok(())
}

/// Runs until SIGINT/SIGTERM, retrying failed polls on the next interval.
pub async fn run(
    store: PgSkillStore,
    interval: Duration,
) -> Result<(), Box<dyn std::error::Error>> {
    let (client, api) = kubernetes_client()?;
    loop {
        if let Err(error) = one_pass(&store, &client, &api).await {
            tracing::error!(%error, "AgentSkill reconciliation failed");
        }
        tokio::select! {
            _ = tokio::time::sleep(interval) => {},
            _ = tokio::signal::ctrl_c() => break,
        }
    }
    Ok(())
}
