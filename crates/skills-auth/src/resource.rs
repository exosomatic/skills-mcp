//! Protected-resource metadata (RFC 9728). An MCP client that gets a 401 from this server reads it to
//! learn which authorization server issues the tokens this server accepts, and which scopes to ask for.
//!
//! The resource identifier is `AUTH_OIDC_AUDIENCE`, which must be the absolute URL of the MCP endpoint,
//! such as `https://skills.example.com/mcp`. Tokens are bound to it by the client's `resource` parameter
//! (RFC 8707), so the audience check and this document name the same thing.

use serde::Serialize;
use skills_core::BoxError;

/// The well-known prefix that RFC 9728 inserts before the resource's path.
const WELL_KNOWN: &str = "/.well-known/oauth-protected-resource";

/// The metadata document. Only the RFC 9728 fields are serialized.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct ProtectedResource {
    pub resource: String,
    pub authorization_servers: Vec<String>,
    pub scopes_supported: Vec<String>,
    pub bearer_methods_supported: Vec<String>,
    /// Where the document is served, as an absolute URL. Sent in the 401 challenge. Not serialized.
    #[serde(skip)]
    pub metadata_url: String,
    /// The path the server answers on: the well-known path with the resource's path appended.
    #[serde(skip)]
    pub metadata_path: String,
}

impl ProtectedResource {
    /// Builds the document for `resource`, an absolute URL.
    pub fn new(
        resource: &str,
        authorization_server: &str,
        scopes: Vec<String>,
    ) -> Result<Self, BoxError> {
        let url = reqwest::Url::parse(resource)?;
        let resource_path = url.path().trim_end_matches('/');
        let metadata_path = format!("{WELL_KNOWN}{resource_path}");
        Ok(Self {
            resource: resource.to_string(),
            authorization_servers: vec![authorization_server.to_string()],
            scopes_supported: scopes,
            bearer_methods_supported: vec!["header".to_string()],
            metadata_url: format!("{}{metadata_path}", url.origin().ascii_serialization()),
            metadata_path,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn metadata_sits_at_the_well_known_path_for_the_resource_path() {
        let meta = ProtectedResource::new(
            "https://skills.example.com/mcp",
            "https://login.example.com/realms/skills",
            vec!["skills:read".into()],
        )
        .unwrap();
        assert_eq!(
            meta.metadata_path,
            "/.well-known/oauth-protected-resource/mcp"
        );
        assert_eq!(
            meta.metadata_url,
            "https://skills.example.com/.well-known/oauth-protected-resource/mcp"
        );
    }

    #[test]
    fn root_resource_uses_the_bare_well_known_path() {
        let meta = ProtectedResource::new(
            "https://skills.example.com",
            "https://issuer.example",
            vec![],
        )
        .unwrap();
        assert_eq!(meta.metadata_path, "/.well-known/oauth-protected-resource");
    }

    #[test]
    fn serializes_only_the_rfc_fields() {
        let meta = ProtectedResource::new(
            "https://skills.example.com/mcp",
            "https://issuer.example",
            vec!["skills:read".into()],
        )
        .unwrap();
        let json = serde_json::to_value(&meta).unwrap();
        let mut keys: Vec<&str> = json
            .as_object()
            .unwrap()
            .keys()
            .map(String::as_str)
            .collect();
        keys.sort_unstable();
        assert_eq!(
            keys,
            [
                "authorization_servers",
                "bearer_methods_supported",
                "resource",
                "scopes_supported"
            ]
        );
    }
}
