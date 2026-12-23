//! MCP server built on rmcp.
//!
//! rmcp handles framing, the lifecycle and protocol version negotiation. This module maps
//! requests onto a [`SkillSource`]: the skills extension (SEP-2640) and two tools that let
//! agents list and read skills.

use std::future::Future;
use std::sync::{Arc, LazyLock};
use std::time::Instant;

use base64::Engine as _;
use opentelemetry::metrics::{Counter, Histogram};
use opentelemetry::{KeyValue, global};
use rmcp::handler::server::router::tool::ToolRouter;
use rmcp::handler::server::wrapper::Parameters;
use rmcp::model::{
    CacheScope, CallToolResult, ContentBlock, GetSkillRequestParams, GetSkillResult,
    Implementation, ListSkillsResult, PaginatedRequestParams, ReadResourceRequestParams,
    ReadResourceResponse, ReadResourceResult, ResourceContents, ServerCapabilities, ServerConfig,
    Skill, SkillFrontmatter, SkillResource, SkillResources,
};
use rmcp::service::RequestContext;
use rmcp::transport::streamable_http_server::session::never::NeverSessionManager;
use rmcp::transport::streamable_http_server::{StreamableHttpServerConfig, StreamableHttpService};
use rmcp::{ErrorData, RoleServer, ServerHandler, tool, tool_handler, tool_router};
use schemars::JsonSchema;
use serde::Deserialize;
use serde_json::{Value, json};
use skills_core::path::{SKILL_FILE, skill_uri, split_uri};
use skills_core::{BoxError, SkillFile, SkillSource, SkillSummary};
use tracing::Instrument;

/// Tool calls by tool name and outcome (`ok`, `tool_error` or `protocol_error`).
static TOOL_CALLS: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .u64_counter("skills.mcp.tool.calls")
        .with_description("MCP tool calls, by tool and outcome.")
        .build()
});

/// Tool call duration in seconds, by tool and outcome.
static TOOL_DURATION: LazyLock<Histogram<f64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .f64_histogram("skills.mcp.tool.duration")
        .with_unit("s")
        .with_description("Duration of MCP tool calls.")
        .build()
});

/// Successful reads and metadata accesses, by MCP operation and skill.
static RESOURCE_ACCESSES: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .u64_counter("skills.mcp.resource.accesses")
        .with_description("Successful MCP accesses to skills and their files.")
        .build()
});

fn record_skill_access(operation: &'static str, skill: &str) {
    tracing::info!(
        "mcp.operation" = operation,
        "skill.path" = skill,
        outcome = "ok",
        "MCP skill accessed"
    );
    RESOURCE_ACCESSES.add(
        1,
        &[
            KeyValue::new("mcp.operation", operation),
            KeyValue::new("skill.path", skill.to_owned()),
            KeyValue::new("outcome", "ok"),
        ],
    );
}

fn record_file_access(operation: &'static str, skill: &str, file: &str) {
    tracing::info!(
        "mcp.operation" = operation,
        "skill.path" = skill,
        "file.path" = file,
        outcome = "ok",
        "MCP skill file accessed"
    );
    let attributes = [
        KeyValue::new("mcp.operation", operation),
        KeyValue::new("skill.path", skill.to_owned()),
        KeyValue::new("outcome", "ok"),
    ];
    RESOURCE_ACCESSES.add(1, &attributes);
}

/// Runs one tool call inside its own span and records its metrics.
async fn observed<F>(tool: &'static str, call: F) -> Result<CallToolResult, ErrorData>
where
    F: Future<Output = Result<CallToolResult, ErrorData>>,
{
    let span = tracing::info_span!("MCP tool call", "mcp.tool.name" = tool);
    let start = Instant::now();
    let result = call.instrument(span).await;
    let outcome = match &result {
        Ok(r) if r.is_error == Some(true) => "tool_error",
        Ok(_) => "ok",
        Err(_) => "protocol_error",
    };
    let attributes = [
        KeyValue::new("mcp.tool.name", tool),
        KeyValue::new("outcome", outcome),
    ];
    TOOL_CALLS.add(1, &attributes);
    TOOL_DURATION.record(start.elapsed().as_secs_f64(), &attributes);
    result
}

/// Skills per `skills/list` page.
const PAGE_SIZE: usize = 100;
/// How long clients may cache listings, in milliseconds. Writes reach clients after this long.
const LISTING_TTL_MS: u64 = 30_000;
/// Default and maximum page size for the `list_skills` tool.
const TOOL_PAGE_DEFAULT: usize = 50;
const TOOL_PAGE_MAX: usize = 100;

/// The MCP server. Cheap to clone: it holds an `Arc` to the library. It only reads, so it needs no
/// write access.
#[derive(Clone)]
pub struct SkillsServer {
    library: Arc<dyn SkillSource>,
    tool_router: ToolRouter<Self>,
}

impl SkillsServer {
    pub fn new(library: Arc<dyn SkillSource>) -> Self {
        Self {
            library,
            tool_router: Self::tool_router(),
        }
    }
}

/// MCP over Streamable HTTP, stateless: no session is kept in this process, so any replica can
/// serve any request. Each request gets a [`SkillsServer`] over the same library.
pub fn http_service(
    library: Arc<dyn SkillSource>,
    config: StreamableHttpServerConfig,
) -> StreamableHttpService<SkillsServer, NeverSessionManager> {
    StreamableHttpService::new(
        move || Ok(SkillsServer::new(library.clone())),
        Arc::new(NeverSessionManager::default()),
        config,
    )
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ListSkillsArgs {
    /// `nextCursor` from the previous page. Omit for the first page.
    cursor: Option<String>,
    /// Page size, 1 to 100 (larger values are clamped to 100). Defaults to 50.
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct SearchSkillsArgs {
    /// Search terms for skill paths, names, and descriptions.
    query: String,
    /// `nextCursor` from the previous search page.
    cursor: Option<String>,
    /// Page size, 1 to 100. Defaults to 50.
    limit: Option<usize>,
}

#[derive(Debug, Deserialize, JsonSchema)]
pub struct ReadSkillFileArgs {
    /// Skill path, e.g. `acme/billing/refunds`.
    skill: String,
    /// File path inside the skill. Defaults to `SKILL.md`.
    file: Option<String>,
}

#[tool_router]
impl SkillsServer {
    /// Browse available skills and read the instructions that apply to a task.
    #[tool(
        name = "list_skills",
        description = "List available skills and their descriptions. Use this to browse the catalog; use search_skills when you know the task or topic you need help with. Read a relevant skill's SKILL.md with read_skill_file and follow its instructions when they apply. Results include each skill's path, description, and file paths; pass nextCursor to continue."
    )]
    async fn tool_list_skills(
        &self,
        Parameters(args): Parameters<ListSkillsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        observed("list_skills", async move {
            let limit = args
                .limit
                .unwrap_or(TOOL_PAGE_DEFAULT)
                .clamp(1, TOOL_PAGE_MAX);
            let cursor = args.cursor;
            let summaries = match self.library.list_skills(cursor.as_deref(), limit).await {
                Ok(summaries) => summaries,
                Err(e) => return Ok(failure(internal_message(e))),
            };
            for summary in &summaries {
                record_skill_access("list_skills", &summary.path);
            }

            let text = if summaries.is_empty() {
                "No skills found.".to_string()
            } else {
                summaries
                    .iter()
                    .map(|s| format!("{} — {}", s.path, description_of(s)))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let mut structured = json!({
                "skills": summaries.iter().map(|s| json!({
                    "path": s.path,
                    "description": description_of(s),
                    "files": s.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
            });
            if let (true, Some(last)) = (summaries.len() == limit, summaries.last()) {
                structured["nextCursor"] = Value::String(last.path.clone());
            }
            Ok(success(text, structured))
        })
        .await
    }

    /// Find skills relevant to a task or topic, then read their instructions.
    #[tool(
        name = "search_skills",
        description = "Find skills relevant to a task or topic by searching skill paths, names, and descriptions. Use this instead of listing the full catalog when you have a specific need. Read a promising skill's SKILL.md with read_skill_file; pass the result's path as the skill argument. Results include descriptions and file paths; pass nextCursor to continue."
    )]
    async fn tool_search_skills(
        &self,
        Parameters(args): Parameters<SearchSkillsArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        observed("search_skills", async move {
            let query = args.query.trim();
            if query.is_empty() || query.len() > 256 {
                return Ok(failure("query must be between 1 and 256 characters".into()));
            }
            let limit = args
                .limit
                .unwrap_or(TOOL_PAGE_DEFAULT)
                .clamp(1, TOOL_PAGE_MAX);
            let page = match self
                .library
                .search_skills(query, args.cursor.as_deref(), limit)
                .await
            {
                Ok(summaries) => summaries,
                Err(e) => return Ok(failure(internal_message(e))),
            };
            let text = if page.skills.is_empty() {
                "No skills found.".to_string()
            } else {
                page.skills
                    .iter()
                    .map(|s| format!("{} — {}", s.path, description_of(s)))
                    .collect::<Vec<_>>()
                    .join("\n")
            };
            let structured = json!({
                "skills": page.skills.iter().map(|s| json!({
                    "path": s.path,
                    "description": description_of(s),
                    "files": s.files.iter().map(|f| f.path.clone()).collect::<Vec<_>>(),
                })).collect::<Vec<_>>(),
                "nextCursor": page.next_cursor,
            });
            Ok(success(text, structured))
        })
        .await
    }

    /// Read a skill's instructions or a supporting file.
    #[tool(
        name = "read_skill_file",
        description = "Read a skill's SKILL.md or one of its supporting files. Start with SKILL.md to get the skill's instructions, then read referenced files as needed; follow the instructions when they apply. Set skill to the path returned by list_skills or search_skills. file is the path inside that skill and defaults to SKILL.md. Returns text (or base64 for non-UTF-8 files) and file metadata."
    )]
    async fn tool_read_skill_file(
        &self,
        Parameters(args): Parameters<ReadSkillFileArgs>,
    ) -> Result<CallToolResult, ErrorData> {
        observed("read_skill_file", async move {
            let file_path = args.file.unwrap_or_else(|| SKILL_FILE.to_string());
            let rest = match split_uri(&skill_uri(&args.skill, &file_path)) {
                Ok(rest) => rest.to_string(),
                Err(e) => return Ok(failure(e.to_string())),
            };
            let found = match self.library.read_file(&rest).await {
                Ok(Some(found)) if found.skill_path == args.skill => found,
                Ok(_) => {
                    return Ok(failure(format!(
                        "file not found: {file_path} in skill {}",
                        args.skill
                    )));
                }
                Err(e) => return Ok(failure(internal_message(e))),
            };

            let SkillFile {
                path,
                mime_type,
                digest,
                size,
                content,
            } = found.file;
            record_file_access("read_skill_file", &found.skill_path, &path);
            let (text, encoding) = match String::from_utf8(content) {
                Ok(text) => (text, "utf8"),
                Err(e) => (encode_base64(&e.into_bytes()), "base64"),
            };
            Ok(success(
                text,
                json!({
                    "skill": found.skill_path,
                    "file": path,
                    "mimeType": mime_type,
                    "digest": digest,
                    "size": size,
                    "encoding": encoding,
                }),
            ))
        })
        .await
    }
}

#[tool_handler(router = self.tool_router)]
impl ServerHandler for SkillsServer {
    fn get_info(&self) -> ServerConfig {
        ServerConfig::new(
            ServerCapabilities::builder()
                .enable_tools()
                .enable_resources()
                .enable_skills()
                .build(),
        )
        .with_server_info(Implementation::new("skills-mcp", env!("CARGO_PKG_VERSION")))
        .with_instructions(
            "Discover and read reusable skills: task-specific instructions and reference files for agents. Search for a skill relevant to the current task, read its SKILL.md, and follow its instructions when they apply. Use supporting files for additional detail. This server is read-only; skill changes are managed through the HTTP API.",
        )
    }

    /// SEP-2640 `skills/list`: one page of skills.
    #[tracing::instrument(name = "MCP skills/list", skip_all)]
    async fn list_skills(
        &self,
        request: Option<PaginatedRequestParams>,
        _context: RequestContext<RoleServer>,
    ) -> Result<ListSkillsResult, ErrorData> {
        let cursor = request.and_then(|p| p.cursor);
        let summaries = self
            .library
            .list_skills(cursor.as_deref(), PAGE_SIZE)
            .await
            .map_err(internal)?;
        for summary in &summaries {
            record_skill_access("skills/list", &summary.path);
        }

        let next_cursor = (summaries.len() == PAGE_SIZE)
            .then(|| summaries.last().map(|s| s.path.clone()))
            .flatten();
        let mut result =
            ListSkillsResult::with_all_items(summaries.iter().map(skill_entry).collect());
        result.next_cursor = next_cursor;
        result.ttl_ms = Some(LISTING_TTL_MS);
        result.cache_scope = Some(CacheScope::Public);
        Ok(result)
    }

    /// SEP-2640 `skills/get`: one skill by its `SKILL.md` URI.
    #[tracing::instrument(name = "MCP skills/get", skip_all)]
    async fn get_skill(
        &self,
        request: GetSkillRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<GetSkillResult, ErrorData> {
        let skill_path = skill_path_from_uri(&request.uri)?.to_string();
        let summary = self
            .library
            .get_skill(&skill_path)
            .await
            .map_err(internal)?
            .ok_or_else(|| invalid(format!("unknown skill: {}", request.uri)))?;
        record_skill_access("skills/get", &summary.path);
        Ok(GetSkillResult::new(skill_entry(&summary))
            .with_ttl_ms(LISTING_TTL_MS)
            .with_cache_scope(CacheScope::Public))
    }

    /// `resources/read` for any `skill://` file.
    #[tracing::instrument(name = "MCP resources/read", skip_all)]
    async fn read_resource(
        &self,
        request: ReadResourceRequestParams,
        _context: RequestContext<RoleServer>,
    ) -> Result<ReadResourceResponse, ErrorData> {
        let uri = request.uri;
        let rest = split_uri(&uri)
            .map_err(|e| invalid(e.to_string()))?
            .to_string();
        let found = self
            .library
            .read_file(&rest)
            .await
            .map_err(internal)?
            .ok_or_else(|| invalid(format!("resource not found: {uri}")))?;

        record_file_access("resources/read", &found.skill_path, &found.file.path);

        let mime_type = found.file.mime_type.clone();
        let contents = match String::from_utf8(found.file.content) {
            Ok(text) => ResourceContents::text(text, uri.clone()),
            Err(e) => ResourceContents::blob(encode_base64(&e.into_bytes()), uri.clone()),
        }
        .with_mime_type(mime_type);
        Ok(ReadResourceResult::new(vec![contents]).into())
    }
}

/// Maps a skill to rmcp's listing type. Frontmatter keys other than `name` and `description`
/// are passed through.
fn skill_entry(summary: &SkillSummary) -> Skill {
    let fields = summary.frontmatter.as_object().cloned().unwrap_or_default();
    let text = |key: &str| {
        fields
            .get(key)
            .and_then(Value::as_str)
            .unwrap_or_default()
            .to_string()
    };
    let mut frontmatter = SkillFrontmatter::new(text("name"), text("description"));
    for (key, value) in &fields {
        if key != "name" && key != "description" {
            frontmatter = frontmatter.with_field(key.clone(), value.clone());
        }
    }
    let files = summary
        .files
        .iter()
        .map(|f| SkillResource::new(skill_uri(&summary.path, &f.path), f.digest.clone(), f.size))
        .collect();
    Skill::new(
        skill_uri(&summary.path, SKILL_FILE),
        frontmatter,
        SkillResources::Files(files),
    )
}

fn skill_path_from_uri(uri: &str) -> Result<&str, ErrorData> {
    let rest = split_uri(uri).map_err(|e| invalid(e.to_string()))?;
    rest.strip_suffix(&format!("/{SKILL_FILE}"))
        .ok_or_else(|| invalid("skills/get requires a SKILL.md URI"))
}

fn description_of(summary: &SkillSummary) -> &str {
    summary
        .frontmatter
        .get("description")
        .and_then(Value::as_str)
        .unwrap_or("")
}

fn success(text: String, structured: Value) -> CallToolResult {
    let mut result = CallToolResult::success(vec![ContentBlock::text(text)]);
    result.structured_content = Some(structured);
    result
}

/// A tool failure the model sees, with `isError` set.
fn failure(message: String) -> CallToolResult {
    CallToolResult::error(vec![ContentBlock::text(message)])
}

/// Logs an internal error and returns a message that doesn't expose it.
fn internal_message(err: BoxError) -> String {
    tracing::error!(error = %err, "internal error");
    "internal error".to_string()
}

fn internal(err: impl std::fmt::Display) -> ErrorData {
    tracing::error!(error = %err, "internal error");
    ErrorData::internal_error("internal error", None)
}

fn invalid(message: impl Into<String>) -> ErrorData {
    ErrorData::invalid_params(message.into(), None)
}

fn encode_base64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeMap;
    use std::sync::Mutex;

    use rmcp::model::{
        CallToolRequestParams, ErrorCode, ReadResourceRequestParams, ResourceContents,
    };
    use rmcp::service::{RunningService, ServiceError};
    use rmcp::{RoleClient, ServiceExt};
    use serde_json::json;
    use skills_core::path::split_candidates;
    use skills_core::{FileContent, FileEntry, Skill, SkillSearchPage, SkillSource, Writers};

    use super::*;

    /// In-memory library, so these tests need no database. It applies the same validation as
    /// the Postgres store.
    #[derive(Default)]
    struct FakeLibrary {
        skills: Mutex<BTreeMap<String, Skill>>,
    }

    impl FakeLibrary {
        fn with_skill(path: &str, files: &[(&str, &str)]) -> Arc<Self> {
            let lib = Self::default();
            let name = path.rsplit('/').next().unwrap();
            let skill = Skill {
                path: path.to_string(),
                frontmatter: json!({ "name": name, "description": "test skill", "license": "MIT" }),
                files: files
                    .iter()
                    .map(|(p, c)| SkillFile::new(p.to_string(), c.as_bytes().to_vec()))
                    .collect(),
            };
            lib.skills.lock().unwrap().insert(path.to_string(), skill);
            Arc::new(lib)
        }

        fn digest_of(&self, skill: &str, file: &str) -> String {
            let skills = self.skills.lock().unwrap();
            skills[skill]
                .files
                .iter()
                .find(|f| f.path == file)
                .unwrap()
                .digest
                .clone()
        }
    }

    fn summary(skill: &Skill) -> SkillSummary {
        SkillSummary {
            path: skill.path.clone(),
            frontmatter: skill.frontmatter.clone(),
            files: skill
                .files
                .iter()
                .map(|f| FileEntry {
                    path: f.path.clone(),
                    digest: f.digest.clone(),
                    size: f.size,
                })
                .collect(),
        }
    }

    #[async_trait::async_trait]
    impl SkillSource for FakeLibrary {
        async fn search_skills(
            &self,
            query: &str,
            after: Option<&str>,
            limit: usize,
        ) -> Result<SkillSearchPage, BoxError> {
            let query = query.to_lowercase();
            let skills = self.skills.lock().unwrap();
            let mut summaries: Vec<SkillSummary> = skills
                .values()
                .filter(|s| {
                    after.is_none_or(|a| s.path.as_str() > a)
                        && format!(
                            "{} {} {}",
                            s.path,
                            s.frontmatter["name"].as_str().unwrap_or_default(),
                            s.frontmatter["description"].as_str().unwrap_or_default()
                        )
                        .to_lowercase()
                        .contains(&query)
                })
                .map(summary)
                .collect();
            let has_more = summaries.len() > limit;
            summaries.truncate(limit);
            let next_cursor = has_more
                .then(|| summaries.last().map(|skill| skill.path.clone()))
                .flatten();
            Ok(SkillSearchPage {
                skills: summaries,
                next_cursor,
            })
        }

        async fn read_own_files(
            &self,
            _skill_path: &str,
        ) -> Result<Option<Vec<FileContent>>, BoxError> {
            Ok(None)
        }

        async fn skill_writers(&self, _skill_path: &str) -> Result<Option<Writers>, BoxError> {
            Ok(None)
        }

        async fn list_skills(
            &self,
            after: Option<&str>,
            limit: usize,
        ) -> Result<Vec<SkillSummary>, BoxError> {
            let skills = self.skills.lock().unwrap();
            Ok(skills
                .values()
                .filter(|s| after.is_none_or(|a| s.path.as_str() > a))
                .take(limit)
                .map(summary)
                .collect())
        }

        async fn get_skill(&self, skill_path: &str) -> Result<Option<SkillSummary>, BoxError> {
            Ok(self.skills.lock().unwrap().get(skill_path).map(summary))
        }

        async fn read_file(&self, uri_rest: &str) -> Result<Option<FileContent>, BoxError> {
            let skills = self.skills.lock().unwrap();
            // Longest skill path first, as the Postgres store does.
            for (skill_path, file_path) in split_candidates(uri_rest).into_iter().rev() {
                if let Some(file) = skills
                    .get(&skill_path)
                    .and_then(|s| s.files.iter().find(|f| f.path == file_path))
                {
                    return Ok(Some(FileContent {
                        skill_path,
                        file: file.clone(),
                    }));
                }
            }
            Ok(None)
        }
    }

    const SKILL_MD: &str = "---\nname: git\ndescription: d\n---\n";

    /// Starts the server on an in-memory stream and connects an rmcp client to it.
    async fn connect(library: Arc<dyn SkillSource>) -> RunningService<RoleClient, ()> {
        let (server_io, client_io) = tokio::io::duplex(1 << 16);
        tokio::spawn(async move {
            let running = SkillsServer::new(library)
                .serve(server_io)
                .await
                .expect("server starts");
            let _ = running.waiting().await;
        });
        ().serve(client_io).await.expect("client connects")
    }

    fn args(value: serde_json::Value) -> serde_json::Map<String, serde_json::Value> {
        value.as_object().cloned().expect("object arguments")
    }

    #[tokio::test]
    async fn skills_list_carries_frontmatter_and_manifest() {
        let lib = FakeLibrary::with_skill("git", &[("SKILL.md", SKILL_MD), ("notes.md", "v1")]);
        let client = connect(lib.clone()).await;
        let page = client.list_skills(None).await.unwrap();
        assert_eq!(page.skills.len(), 1);
        let skill = &page.skills[0];
        assert_eq!(skill.uri, "skill://git/SKILL.md");
        assert_eq!(skill.frontmatter.name, "git");
        assert_eq!(skill.frontmatter.extra["license"], "MIT");
        let SkillResources::Files(files) = &skill.resources else {
            panic!("expected a manifest")
        };
        let uris: Vec<&str> = files.iter().map(|f| f.uri.as_str()).collect();
        assert_eq!(uris, ["skill://git/SKILL.md", "skill://git/notes.md"]);
        assert_eq!(files[1].digest, lib.digest_of("git", "notes.md"));
    }

    #[tokio::test]
    async fn skills_get_requires_a_skill_md_uri() {
        let lib = FakeLibrary::with_skill("git", &[("SKILL.md", SKILL_MD)]);
        let client = connect(lib).await;
        let ok = client
            .get_skill(GetSkillRequestParams::new("skill://git/SKILL.md"))
            .await
            .unwrap();
        assert_eq!(ok.skill.frontmatter.name, "git");
        let err = client
            .get_skill(GetSkillRequestParams::new("skill://git/notes.md"))
            .await
            .unwrap_err();
        assert_invalid_params(err);
    }

    #[tokio::test]
    async fn resources_read_returns_text_and_rejects_missing_files() {
        let lib = FakeLibrary::with_skill("git", &[("SKILL.md", SKILL_MD), ("notes.md", "v1")]);
        let client = connect(lib).await;
        let read = client
            .read_resource(ReadResourceRequestParams::new("skill://git/notes.md"))
            .await
            .unwrap();
        match &read.contents[0] {
            ResourceContents::TextResourceContents { text, .. } => assert_eq!(text, "v1"),
            other => panic!("expected text, got {other:?}"),
        }
        let missing = client
            .read_resource(ReadResourceRequestParams::new("skill://git/missing.md"))
            .await;
        assert_invalid_params(missing.unwrap_err());
    }

    #[tokio::test]
    async fn traversal_in_uri_is_rejected_before_lookup() {
        let lib = FakeLibrary::with_skill("git", &[("SKILL.md", SKILL_MD)]);
        let client = connect(lib).await;
        let err = client
            .read_resource(ReadResourceRequestParams::new("skill://../etc/passwd"))
            .await
            .unwrap_err();
        assert_invalid_params(err);
    }

    #[tokio::test]
    async fn tools_list_exposes_only_the_read_tools() {
        let client = connect(FakeLibrary::with_skill("git", &[("SKILL.md", SKILL_MD)])).await;
        let tools = client.list_tools(None).await.unwrap();
        let mut names: Vec<&str> = tools.tools.iter().map(|t| t.name.as_ref()).collect();
        names.sort_unstable();
        let list_description = tools
            .tools
            .iter()
            .find(|tool| tool.name == "list_skills")
            .and_then(|tool| tool.description.as_deref())
            .unwrap();
        assert!(list_description.contains("browse the catalog"));
        assert!(!list_description.contains("repository work"));

        let read_description = tools
            .tools
            .iter()
            .find(|tool| tool.name == "read_skill_file")
            .and_then(|tool| tool.description.as_deref())
            .unwrap();
        assert!(read_description.contains("follow the instructions"));
        assert_eq!(names, ["list_skills", "read_skill_file", "search_skills"]);

        let library: Arc<dyn SkillSource> = Arc::new(FakeLibrary::default());
        let instructions = SkillsServer::new(library).get_info().instructions.unwrap();
        assert!(instructions.contains("read its SKILL.md"));
        assert!(instructions.contains("read-only"));
    }

    #[tokio::test]
    async fn read_tool_returns_digest_and_rejects_other_skills_files() {
        let lib = FakeLibrary::with_skill("git", &[("SKILL.md", SKILL_MD), ("notes.md", "v1")]);
        let client = connect(lib.clone()).await;
        let result = client
            .call_tool(
                CallToolRequestParams::new("read_skill_file").with_arguments(args(json!({
                    "skill": "git", "file": "notes.md"
                }))),
            )
            .await
            .unwrap();
        assert_eq!(
            result.structured_content.unwrap()["digest"],
            lib.digest_of("git", "notes.md")
        );

        let missing = client
            .call_tool(
                CallToolRequestParams::new("read_skill_file").with_arguments(args(json!({
                    "skill": "git", "file": "nope.md"
                }))),
            )
            .await
            .unwrap();
        assert_eq!(missing.is_error, Some(true));
    }

    #[tokio::test]
    async fn unknown_tool_is_a_protocol_error() {
        let client = connect(FakeLibrary::with_skill("git", &[("SKILL.md", SKILL_MD)])).await;
        let err = client.call_tool(CallToolRequestParams::new("nope")).await;
        assert!(err.is_err());
    }

    fn assert_invalid_params(err: ServiceError) {
        match err {
            ServiceError::McpError(data) => assert_eq!(data.code, ErrorCode::INVALID_PARAMS),
            other => panic!("expected a JSON-RPC error, got {other:?}"),
        }
    }
}
