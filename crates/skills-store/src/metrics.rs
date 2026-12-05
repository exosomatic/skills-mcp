//! Metrics recorded by the store. Durations are in seconds. Labels come from fixed sets, so
//! cardinality stays bounded.

use std::sync::{LazyLock, OnceLock};
use std::time::Instant;

use opentelemetry::metrics::{Counter, Histogram, ObservableGauge};
use opentelemetry::{KeyValue, global};

use crate::PgPool;

static STORE_OPERATION: LazyLock<Histogram<f64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .f64_histogram("skills.store.operation.duration")
        .with_unit("s")
        .with_description("Duration of a store operation, by operation and outcome.")
        .build()
});

static CONNECTION_WAIT: LazyLock<Histogram<f64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .f64_histogram("db.client.connection.wait_time")
        .with_unit("s")
        .with_description("Time a request waited for a database connection from the pool.")
        .build()
});

static BLOB_OPERATION: LazyLock<Histogram<f64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .f64_histogram("skills.blob.operation.duration")
        .with_unit("s")
        .with_description("Duration of an object storage operation, including retries.")
        .build()
});

static BLOB_RETRIES: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .u64_counter("skills.blob.retries")
        .with_description("Object storage operations retried after a transient failure.")
        .build()
});

static BLOB_REJECTED: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .u64_counter("skills.blob.circuit_rejected")
        .with_description(
            "Object storage operations refused without a call because the circuit is open.",
        )
        .build()
});

static CONTENT_DELETED: LazyLock<Counter<u64>> = LazyLock::new(|| {
    global::meter("skills-mcp")
        .u64_counter("skills.content.gc.deleted")
        .with_description("Unreferenced content objects deleted by garbage collection.")
        .build()
});

/// Records one store operation. `operation` is the store method name.
pub(crate) fn store_operation(operation: &'static str, started: Instant, ok: bool) {
    STORE_OPERATION.record(
        started.elapsed().as_secs_f64(),
        &[
            KeyValue::new("skills.store.operation", operation),
            KeyValue::new("outcome", outcome(ok)),
        ],
    );
}

pub(crate) fn connection_wait(started: Instant) {
    CONNECTION_WAIT.record(started.elapsed().as_secs_f64(), &[]);
}

pub(crate) fn blob_operation(operation: &'static str, started: Instant, ok: bool) {
    BLOB_OPERATION.record(
        started.elapsed().as_secs_f64(),
        &[
            KeyValue::new("skills.blob.operation", operation),
            KeyValue::new("outcome", outcome(ok)),
        ],
    );
}

pub(crate) fn blob_retry(operation: &'static str) {
    BLOB_RETRIES.add(1, &[KeyValue::new("skills.blob.operation", operation)]);
}

pub(crate) fn blob_rejected(operation: &'static str) {
    BLOB_REJECTED.add(1, &[KeyValue::new("skills.blob.operation", operation)]);
}

pub(crate) fn content_deleted(count: u64) {
    CONTENT_DELETED.add(count, &[]);
}

fn outcome(ok: bool) -> &'static str {
    if ok { "ok" } else { "error" }
}

/// The pool gauges, kept for the life of the process.
static POOL_GAUGES: OnceLock<(ObservableGauge<u64>, ObservableGauge<u64>)> = OnceLock::new();

/// Registers the pool gauges once per process. Every store in the process shares them, so the
/// first pool registered is the one reported.
pub(crate) fn register_pool_gauges(pool: PgPool) {
    POOL_GAUGES.get_or_init(|| {
        let waiting_pool = pool.clone();
        let usage = global::meter("skills-mcp")
            .u64_observable_gauge("db.client.connection.count")
            .with_description("Database connections in the pool, by state.")
            .with_callback(move |observer| {
                let status = pool.status();
                let used = status.size.saturating_sub(status.available);
                observer.observe(
                    used as u64,
                    &[KeyValue::new("db.client.connection.state", "used")],
                );
                observer.observe(
                    status.available as u64,
                    &[KeyValue::new("db.client.connection.state", "idle")],
                );
            })
            .build();
        let waiting = global::meter("skills-mcp")
            .u64_observable_gauge("db.client.connection.pending_requests")
            .with_description("Requests waiting for a database connection.")
            .with_callback(move |observer| {
                observer.observe(waiting_pool.status().waiting as u64, &[]);
            })
            .build();
        (usage, waiting)
    });
}
