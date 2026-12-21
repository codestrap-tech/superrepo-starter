use std::collections::HashMap;

use anyhow::Context;
use opentelemetry::{KeyValue, propagation::TextMapPropagator, trace::TracerProvider as _};
use opentelemetry_otlp::WithExportConfig;
use opentelemetry_sdk::{Resource, propagation::TraceContextPropagator, trace::SdkTracerProvider};
use tracing_opentelemetry::OpenTelemetrySpanExt;
use tracing_subscriber::{
    EnvFilter, Layer, filter::LevelFilter, layer::SubscriberExt, util::SubscriberInitExt,
};

use crate::config::Config;

pub struct Telemetry {
    traces: Option<SdkTracerProvider>,
}

impl Drop for Telemetry {
    fn drop(&mut self) {
        if let Some(traces) = self.traces.take() {
            let _ = traces.shutdown();
        }
    }
}

pub fn current_trace_id() -> Option<String> {
    use opentelemetry::trace::TraceContextExt;

    let context = tracing::Span::current().context();
    let span = context.span();
    let span_context = span.span_context();
    span_context
        .is_valid()
        .then(|| span_context.trace_id().to_string())
}

pub fn current_traceparent() -> Option<String> {
    let mut carrier = HashMap::new();
    TraceContextPropagator::new().inject_context(&tracing::Span::current().context(), &mut carrier);
    carrier.remove("traceparent")
}

pub fn continue_trace(span: &tracing::Span, traceparent: Option<&str>) {
    let Some(traceparent) = traceparent else {
        return;
    };
    let carrier = HashMap::from([("traceparent".to_owned(), traceparent.to_owned())]);
    let context = TraceContextPropagator::new().extract(&carrier);
    let _ = span.set_parent(context);
}

pub fn init(config: &Config, service_name: &'static str) -> anyhow::Result<Telemetry> {
    let resource = Resource::builder()
        .with_service_name(service_name)
        .with_attributes([
            KeyValue::new("deployment.environment.name", config.environment.clone()),
            KeyValue::new("service.version", env!("CARGO_PKG_VERSION")),
        ])
        .build();
    let mut traces = SdkTracerProvider::builder().with_resource(resource);
    if let Some(url) = &config.otlp_traces_url {
        let exporter = opentelemetry_otlp::SpanExporter::builder()
            .with_http()
            .with_endpoint(url)
            .build()
            .context("Cannot initialize trace export. Check MALLARD_OTLP_TRACES_URL and the OTLP exporter configuration")?;
        traces = traces.with_batch_exporter(exporter);
    }
    let traces = traces.build();
    let otel = tracing_opentelemetry::layer().with_tracer(traces.tracer(service_name));
    tracing_subscriber::registry()
        .with(
            tracing_subscriber::fmt::layer()
                .json()
                .with_current_span(true)
                .with_filter(
                    EnvFilter::try_from_default_env().unwrap_or_else(|_| EnvFilter::new("info")),
                ),
        )
        .with(otel.with_filter(LevelFilter::INFO))
        .try_init()
        .context("Cannot initialize server tracing. Check the subscriber configuration and that tracing is \
            initialized only once")?;

    metrics_exporter_prometheus::PrometheusBuilder::new()
        .with_http_listener(config.metrics_addr)
        .set_buckets_for_metric(
            metrics_exporter_prometheus::Matcher::Full("mallard_read_seconds".into()),
            &[
                0.005, 0.01, 0.025, 0.05, 0.1, 0.25, 0.5, 1.0, 2.5, 5.0, 10.0, 30.0, 60.0,
            ],
        )?
        .install()
        .context("Cannot start the metrics listener. Check MALLARD_METRICS_ADDR and whether its port is available")?;
    describe_metrics();

    Ok(Telemetry {
        traces: Some(traces),
    })
}

pub fn time_encoding<T>(stage: &'static str, encode: impl FnOnce() -> T) -> T {
    let started = std::time::Instant::now();
    let result = encode();
    metrics::histogram!("mallard_encode_seconds", "stage" => stage)
        .record(started.elapsed().as_secs_f64());
    result
}

fn describe_metrics() {
    use metrics::{Unit, describe_counter, describe_gauge, describe_histogram};
    describe_counter!(
        "mallard_reads_total",
        "Reads by outcome: ok, cached, refused, timeout, too_large, error"
    );
    describe_histogram!(
        "mallard_read_seconds",
        Unit::Seconds,
        "Time to answer a read"
    );
    describe_histogram!(
        "mallard_encode_seconds",
        Unit::Seconds,
        "Time encoding result batches and the final HTTP response, by stage"
    );
    describe_gauge!(
        "mallard_transform_active_workers",
        "Workers executing transforms"
    );
    describe_gauge!(
        "mallard_transform_last_listing_timestamp_seconds",
        Unit::Seconds,
        "Start of the last complete source listing"
    );
    describe_counter!(
        "mallard_transform_checks_failed_total",
        "Failed checks by severity"
    );
    describe_gauge!(
        "mallard_copy_last_failure_timestamp_seconds",
        Unit::Seconds,
        "Last copy failure"
    );
    describe_counter!("mallard_transform_runs_total", "Transform runs by outcome");
    describe_counter!("mallard_batches_committed_total", "Committed file batches");
    describe_counter!("mallard_files_rejected_total", "Rejected source files");
    describe_counter!("mallard_copy_rows_total", "Rows copied to each target");
    describe_gauge!(
        "mallard_transform_last_success_timestamp_seconds",
        Unit::Seconds,
        "Last completed load or SQL run"
    );
    describe_gauge!(
        "mallard_transform_last_failure_timestamp_seconds",
        Unit::Seconds,
        "Last transform failure"
    );
    describe_gauge!(
        "mallard_transform_oldest_queued_seconds",
        Unit::Seconds,
        "Age of the queued transform run"
    );
    describe_histogram!(
        "mallard_transform_duration_seconds",
        Unit::Seconds,
        "Elapsed run time"
    );
    describe_histogram!(
        "mallard_transform_queue_seconds",
        Unit::Seconds,
        "Wait for a transform worker"
    );
}
