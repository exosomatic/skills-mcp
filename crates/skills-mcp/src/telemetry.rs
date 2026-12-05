//! OpenTelemetry setup for traces, metrics and logs.
//!
//! Logs always go to stderr, since stdout carries the MCP protocol. Each signal is also exported
//! over OTLP/HTTP when its endpoint is configured with the standard variables:
//! `OTEL_EXPORTER_OTLP_ENDPOINT`, or the per-signal `OTEL_EXPORTER_OTLP_{TRACES,METRICS,LOGS}_ENDPOINT`.
//! The exporters also read the other standard `OTEL_*` variables (headers, protocol, timeouts).
//! `OTEL_SERVICE_NAME` sets the service name, and `RUST_LOG` the log filter (default `info,rmcp=warn`).

use std::error::Error;

use opentelemetry::global;
use opentelemetry::trace::TracerProvider as _;
use opentelemetry_otlp::{LogExporter, MetricExporter, SpanExporter};
use opentelemetry_sdk::Resource;
use opentelemetry_sdk::logs::SdkLoggerProvider;
use opentelemetry_sdk::metrics::SdkMeterProvider;
use opentelemetry_sdk::propagation::TraceContextPropagator;
use opentelemetry_sdk::trace::SdkTracerProvider;
use tracing_subscriber::EnvFilter;
use tracing_subscriber::layer::SubscriberExt;
use tracing_subscriber::util::SubscriberInitExt;

/// Keeps the exporters alive. Dropping it flushes any buffered telemetry.
pub struct Telemetry {
    tracer: Option<SdkTracerProvider>,
    meter: Option<SdkMeterProvider>,
    logger: Option<SdkLoggerProvider>,
}

/// Whether `signal` (`TRACES`, `METRICS` or `LOGS`) has an endpoint configured.
fn signal_enabled(signal: &str) -> bool {
    std::env::var_os(format!("OTEL_EXPORTER_OTLP_{signal}_ENDPOINT")).is_some()
        || std::env::var_os("OTEL_EXPORTER_OTLP_ENDPOINT").is_some()
}

/// Installs the global tracing subscriber, and the global tracer, meter and propagator.
pub fn init() -> Result<Telemetry, Box<dyn Error>> {
    global::set_text_map_propagator(TraceContextPropagator::new());
    let service = std::env::var("OTEL_SERVICE_NAME").unwrap_or_else(|_| "skills-mcp".into());
    let resource = Resource::builder().with_service_name(service).build();

    let tracer = if signal_enabled("TRACES") {
        let exporter = SpanExporter::builder().with_http().build()?;
        Some(
            SdkTracerProvider::builder()
                .with_batch_exporter(exporter)
                .with_resource(resource.clone())
                .build(),
        )
    } else {
        None
    };
    if let Some(provider) = &tracer {
        global::set_tracer_provider(provider.clone());
    }

    let meter = if signal_enabled("METRICS") {
        let exporter = MetricExporter::builder().with_http().build()?;
        let provider = SdkMeterProvider::builder()
            .with_periodic_exporter(exporter)
            .with_resource(resource.clone())
            .build();
        global::set_meter_provider(provider.clone());
        Some(provider)
    } else {
        None
    };

    let logger = if signal_enabled("LOGS") {
        let exporter = LogExporter::builder().with_http().build()?;
        Some(
            SdkLoggerProvider::builder()
                .with_batch_exporter(exporter)
                .with_resource(resource)
                .build(),
        )
    } else {
        None
    };

    let filter =
        EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info,rmcp=warn"));
    let stderr = tracing_subscriber::fmt::layer()
        .with_writer(std::io::stderr)
        .with_target(false);
    let trace_layer = tracer
        .as_ref()
        .map(|provider| tracing_opentelemetry::layer().with_tracer(provider.tracer("skills-mcp")));
    let log_layer = logger
        .as_ref()
        .map(opentelemetry_appender_tracing::layer::OpenTelemetryTracingBridge::new);

    tracing_subscriber::registry()
        .with(filter)
        .with(stderr)
        .with(trace_layer)
        .with(log_layer)
        .try_init()?;

    Ok(Telemetry {
        tracer,
        meter,
        logger,
    })
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        // Flush what's buffered. Errors here can't be reported through tracing, which is shutting down.
        if let Some(p) = self.tracer.take() {
            let _ = p.shutdown();
        }
        if let Some(p) = self.meter.take() {
            let _ = p.shutdown();
        }
        if let Some(p) = self.logger.take() {
            let _ = p.shutdown();
        }
    }
}
