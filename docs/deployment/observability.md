---
icon: lucide/activity
---

# Observability

skills-mcp emits traces, metrics and logs with [OpenTelemetry](https://opentelemetry.io). Logs always go to
stderr. Traces and metrics are exported over OTLP/HTTP when an endpoint is set.

## Configuration

Configuration uses the standard OpenTelemetry environment variables. Nothing is exported unless an
endpoint is set.

| Variable | Purpose |
|----------|---------|
| `OTEL_EXPORTER_OTLP_ENDPOINT` | Base URL of the OTLP/HTTP receiver, e.g. `http://otel-collector:4318`. Enables all three signals. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT`, `..._METRICS_...`, `..._LOGS_...` | Per-signal endpoints. Enable only that signal. |
| `OTEL_EXPORTER_OTLP_HEADERS` | Headers for the receiver, e.g. authentication. |
| `OTEL_SERVICE_NAME` | Service name. Defaults to `skills-mcp`. |
| `RUST_LOG` | Log filter. Defaults to `info,rmcp=warn`. |

The other standard `OTEL_EXPORTER_OTLP_*` settings, such as timeouts and protocol, are also read.

## What is emitted

**Traces.** One span per API request (`HTTP request`) and per MCP tool call (`MCP tool call`). Request spans
carry the route template, so labels stay bounded. A `traceparent` header joins the caller's trace. Store
calls get `store.*` child spans, and object storage calls get `blob.*` spans with `blob.key`.

**Metrics.**

| Name | Type | Labels |
|------|------|--------|
| `http.server.request.duration` | histogram, seconds | `http.request.method`, `http.route`, `http.response.status_code` |
| `skills.identity.requests` | counter | `skills.identity.name` (API key name or OIDC subject) |
| `skills.mcp.tool.calls` | counter | `mcp.tool.name`, `outcome` (`ok`, `tool_error`, `protocol_error`) |
| `skills.mcp.tool.duration` | histogram, seconds | `mcp.tool.name`, `outcome` |
| `skills.mcp.resource.accesses` | counter | `mcp.operation`, `skill.path`, `outcome` (`ok`) |
| `skills.store.operation.duration` | histogram, seconds | `skills.store.operation` (store method), `outcome` |
| `db.client.connection.wait_time` | histogram, seconds | none. Time a request waited for a pooled connection |
| `db.client.connection.count` | gauge | `db.client.connection.state` (`used`, `idle`) |
| `db.client.connection.pending_requests` | gauge | none. Requests waiting for a connection |
| `skills.blob.operation.duration` | histogram, seconds | `skills.blob.operation` (`put`, `put_stream`, `get`, `list_page`, `delete`, `ping`), `outcome`. Includes retries |
| `skills.blob.retries` | counter | `skills.blob.operation` |
| `skills.blob.circuit_rejected` | counter | `skills.blob.operation`. Calls refused while the circuit is open |
| `skills.content.gc.deleted` | counter | none. Objects removed by `gc-content` |

The pool gauges describe the process's database pool. Each process has one pool.

Identity activity counts authenticated, authorized HTTP requests, including MCP requests; rejected and unauthenticated requests are excluded. The identity label is the stable principal name (an API key name or OIDC subject), never a credential. Its number of metric series grows with the number of active identities.

Resource access metrics cover successful MCP skill listings, skill lookups, and file reads. A listing records
one access for each skill returned on that page. The `skill.path` metric label creates one series per accessed
skill and operation, so series count grows with the catalog. It also exposes skill names to the metrics backend;
review that label before exporting metrics to a shared backend. Structured `info` logs for successful accesses
also include `file.path` for file reads; route and retain access logs accordingly.

The Grafana dashboard shows raw counter totals for tool calls and per-skill reads since each process started.
These values are exact integers from the counters; they reset on process restart. Use rate or increase queries for
time-window views, which Prometheus estimates from scrape samples and may return fractional values.

**Logs** are structured events with their trace context. Internal errors are logged at `error` level with
the details. Successful resource access events are logged at `info` level with the resource paths. Rejected
OIDC access tokens are logged at `warn` level with a reason, without token contents. The client receives only
a generic message for internal errors and rejected credentials.

## Kubernetes

The chart sets the variables from its `otel` values, and `otel.endpoint` is the switch:

```sh
kubectl create secret generic skills-otel-headers \
  --from-literal=OTEL_EXPORTER_OTLP_HEADERS='x-api-key=...'   # only if the receiver needs headers

helm upgrade --install skills-mcp charts/skills-mcp \
  --set otel.endpoint=http://otel-collector.observability:4318 \
  --set otel.headersExistingSecret=skills-otel-headers   # only with the Secret above
```

Leave `otel.endpoint` empty and the API exports nothing. See `charts/skills-mcp/values.yaml` for the other
`otel` values.

## Alerts and dashboard

The chart ships alert rules and a Grafana dashboard, both off by default:

```sh
helm upgrade --install skills-mcp charts/skills-mcp \
  --set observability.prometheusRule.enabled=true \
  --set observability.grafanaDashboard.enabled=true
```

- `observability.prometheusRule` creates a `PrometheusRule` from `charts/skills-mcp/files/alerts.yaml`. It
  needs the Prometheus Operator. Set `observability.prometheusRule.labels` to the labels your Prometheus
  selects rules by.
- `observability.grafanaDashboard` creates a ConfigMap from `charts/skills-mcp/files/dashboard.json` for
  Grafana's dashboard sidecar. The sidecar must select on `observability.grafanaDashboard.sidecarLabel`
  (`grafana_dashboard="1"` by default).

Both use the Prometheus names the OpenTelemetry names translate to, which is what the Collector's
Prometheus exporter emits. Check the names in your pipeline before you rely on them.

## Not yet covered

- Process metrics such as CPU and memory.
- A cache hit rate. The server has no cache yet.
