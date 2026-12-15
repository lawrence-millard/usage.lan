mod aggregate;
mod export;
mod readers;

use std::sync::Arc;

use axum::extract::{Query, State};
use axum::http::header::{HeaderName, HeaderValue, CONTENT_DISPOSITION, CONTENT_TYPE};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Json, Response};
use axum::routing::get;
use axum::Router;
use chrono::Local;
use serde::Deserialize;
use tower_http::services::ServeDir;
use tower_http::set_header::SetResponseHeaderLayer;
use usage_core::models::{UsageReport, AGENTS};

#[derive(Clone)]
struct AppState {
    reader: Arc<dyn Fn() -> readers::ReadOut + Send + Sync>,
}

#[derive(Deserialize)]
struct UsageParams {
    agent: Option<String>,
    days: Option<i64>,
}

type ApiError = (StatusCode, &'static str);

struct UsageFilter {
    agent: String,
    days: i64,
}

impl UsageParams {
    fn validate(self) -> Result<UsageFilter, ApiError> {
        let agent = self.agent.unwrap_or_else(|| "all".to_string());
        if agent != "all" && !AGENTS.contains(&agent.as_str()) {
            return Err((
                StatusCode::BAD_REQUEST,
                "agent must be all, opencode, codex, or cursor",
            ));
        }
        let days = self.days.unwrap_or(30);
        if days != -1 && !(1..=3660).contains(&days) {
            return Err((
                StatusCode::BAD_REQUEST,
                "days must be -1 or between 1 and 3660",
            ));
        }
        Ok(UsageFilter { agent, days })
    }
}

async fn read_report(
    filter: UsageFilter,
    read: impl FnOnce() -> readers::ReadOut + Send + 'static,
) -> Result<UsageReport, ApiError> {
    let out = tokio::task::spawn_blocking(read).await.map_err(|error| {
        log::error!("usage reader task failed: {error}");
        (StatusCode::INTERNAL_SERVER_ERROR, "usage reader failed")
    })?;
    Ok(aggregate::build_report(
        &out.records,
        out.sources,
        &filter.agent,
        filter.days,
        Local::now(),
    ))
}

async fn load_report(state: AppState, params: UsageParams) -> Result<UsageReport, ApiError> {
    let filter = params.validate()?;
    read_report(filter, move || (state.reader)()).await
}

async fn usage_handler(
    State(state): State<AppState>,
    Query(params): Query<UsageParams>,
) -> Result<Json<UsageReport>, ApiError> {
    load_report(state, params).await.map(Json)
}

async fn csv_handler(
    State(state): State<AppState>,
    Query(params): Query<UsageParams>,
) -> Result<Response, ApiError> {
    let report = load_report(state, params).await?;
    Ok(csv_response(&report))
}

fn csv_response(report: &UsageReport) -> Response {
    (
        [
            (CONTENT_TYPE, "text/csv; charset=utf-8"),
            (
                CONTENT_DISPOSITION,
                "attachment; filename=\"usage-daily.csv\"",
            ),
        ],
        export::daily_csv(&report.agent, &report.by_day),
    )
        .into_response()
}

fn api_router() -> Router<AppState> {
    Router::new()
        .route("/api/usage", get(usage_handler))
        .route("/api/usage.csv", get(csv_handler))
        .route("/api/health", get(health))
}

async fn health() -> &'static str {
    "ok"
}

fn header_layer(name: &'static str, value: &'static str) -> SetResponseHeaderLayer<HeaderValue> {
    SetResponseHeaderLayer::overriding(
        HeaderName::from_static(name),
        HeaderValue::from_static(value),
    )
}

#[tokio::main]
async fn main() {
    env_logger::Builder::from_env(env_logger::Env::default().default_filter_or("info")).init();

    let dist = std::env::var("USAGE_DIST")
        .unwrap_or_else(|_| concat!(env!("CARGO_MANIFEST_DIR"), "/../usage-ui/dist").to_string());
    log::info!("serving static files from {dist}");

    let reader = readers::Reader::new();
    let state = AppState {
        reader: Arc::new(move || reader.read()),
    };

    let app = api_router()
        .fallback_service(ServeDir::new(&dist).append_index_html_on_directories(true))
        .layer(header_layer("cross-origin-embedder-policy", "require-corp"))
        .layer(header_layer("cross-origin-opener-policy", "same-origin"))
        .with_state(state);

    // TLS is optional: if USAGE_TLS_CERT + USAGE_TLS_KEY are set, serve HTTPS.
    let cert = std::env::var("USAGE_TLS_CERT").ok();
    let key = std::env::var("USAGE_TLS_KEY").ok();

    let port_env = std::env::var("USAGE_PORT").unwrap_or_default();
    let port: u16 = if let Ok(p) = port_env.parse::<u16>() {
        p
    } else {
        443
    };
    let addr = format!("0.0.0.0:{port}");
    let scheme = if cert.is_some() && key.is_some() {
        "https"
    } else {
        "http"
    };

    println!();
    println!("  AI usage dashboard running");
    println!("    -> {scheme}://usage.local/");
    println!("    -> {scheme}://localhost/");
    println!("  API: {scheme}://usage.local/api/usage");
    println!();

    if let (Some(cert_path), Some(key_path)) = (cert, key) {
        let tls_config = axum_server::tls_rustls::RustlsConfig::from_pem_file(
            std::path::Path::new(&cert_path),
            std::path::Path::new(&key_path),
        )
        .await
        .expect("failed to load TLS cert/key");
        axum_server::bind_rustls(addr.parse::<std::net::SocketAddr>().unwrap(), tls_config)
            .serve(app.into_make_service())
            .await
            .unwrap();
    } else {
        let listener = tokio::net::TcpListener::bind(&addr)
            .await
            .unwrap_or_else(|e| panic!("could not bind {addr}: {e}"));
        axum::serve(listener, app).await.unwrap();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;
    use usage_core::models::UsageRecord;

    fn params(agent: Option<&str>, days: Option<i64>) -> UsageParams {
        UsageParams {
            agent: agent.map(str::to_string),
            days,
        }
    }

    #[test]
    fn validates_defaults_agents_and_day_boundaries() {
        let defaults = params(None, None).validate().unwrap();
        assert_eq!(defaults.agent, "all");
        assert_eq!(defaults.days, 30);
        for agent in std::iter::once("all").chain(AGENTS) {
            for days in [-1, 1, 3660] {
                let filter = params(Some(agent), Some(days)).validate().unwrap();
                assert_eq!(filter.agent, agent);
                assert_eq!(filter.days, days);
            }
        }
        for days in [i64::MIN, -2, 0, 3661, i64::MAX] {
            assert_eq!(
                params(None, Some(days)).validate().err().unwrap().0,
                StatusCode::BAD_REQUEST
            );
        }
        for agent in ["", "unknown", "Codex", " codex", "=cmd"] {
            assert_eq!(
                params(Some(agent), None).validate().err().unwrap().0,
                StatusCode::BAD_REQUEST
            );
        }
    }

    fn fixture() -> readers::ReadOut {
        let record = |agent: &str, cost, tokens| UsageRecord {
            agent: agent.into(),
            sub_agent: String::new(),
            model: "test-model".into(),
            provider: "test-provider".into(),
            ts_ms: 1_577_880_000_000,
            tokens_input: tokens,
            tokens_output: 0,
            tokens_reasoning: 0,
            tokens_cache_read: 0,
            tokens_cache_write: 0,
            cost,
            project: String::new(),
            title: String::new(),
            sessions: 1,
        };
        readers::ReadOut {
            records: vec![record("codex", 1.25, 42), record("opencode", 2.5, 100)],
            sources: Vec::new(),
        }
    }

    async fn test_server(state: AppState) -> (String, tokio::task::JoinHandle<()>) {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let app = api_router().with_state(state);
        let server = tokio::spawn(async move {
            axum::serve(listener, app).await.unwrap();
        });
        (format!("http://{addr}"), server)
    }

    fn client() -> reqwest::Client {
        reqwest::Client::builder()
            .no_proxy()
            .timeout(Duration::from_secs(5))
            .build()
            .unwrap()
    }

    #[tokio::test]
    async fn routes_csv_and_json_with_identical_filters_and_daily_values() {
        let (url, server) = test_server(AppState {
            reader: Arc::new(fixture),
        })
        .await;
        let client = client();
        for agent in ["all", "codex", "cursor"] {
            for days in [-1, 1] {
                let query = format!("agent={agent}&days={days}");
                let json = client
                    .get(format!("{url}/api/usage?{query}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(json.status(), StatusCode::OK);
                let report: UsageReport = json.json().await.unwrap();
                assert_eq!(report.agent, agent);
                assert_eq!(report.days, days);
                if days == -1 {
                    let expected = match agent {
                        "all" => (3.75, 142, 2),
                        "codex" => (1.25, 42, 1),
                        _ => (0.0, 0, 0),
                    };
                    assert_eq!(
                        (
                            report.window.cost,
                            report.window.tokens,
                            report.window.sessions
                        ),
                        expected
                    );
                } else {
                    assert_eq!(report.by_day.len(), 1);
                }
                let csv = client
                    .get(format!("{url}/api/usage.csv?{query}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(csv.status(), StatusCode::OK);
                assert_eq!(csv.headers()[CONTENT_TYPE], "text/csv; charset=utf-8");
                assert_eq!(
                    csv.headers()[CONTENT_DISPOSITION],
                    "attachment; filename=\"usage-daily.csv\""
                );
                assert_eq!(
                    csv.text().await.unwrap(),
                    export::daily_csv(&report.agent, &report.by_day)
                );
            }
        }
        let health = client
            .get(format!("{url}/api/health"))
            .send()
            .await
            .unwrap();
        assert_eq!(health.text().await.unwrap(), "ok");
        server.abort();
    }

    #[tokio::test]
    async fn both_routes_reject_invalid_filters_before_reading_and_report_reader_panics() {
        let (url, server) = test_server(AppState {
            reader: Arc::new(|| panic!("fixture reader failure")),
        })
        .await;
        let client = client();
        for route in ["/api/usage", "/api/usage.csv"] {
            for query in [
                "days=0",
                "days=-2",
                "days=3661",
                "days=9223372036854775807",
                "days=9223372036854775808",
                "days=not-a-number",
                "agent=unknown",
                "agent=",
            ] {
                let response = client
                    .get(format!("{url}{route}?{query}"))
                    .send()
                    .await
                    .unwrap();
                assert_eq!(
                    response.status(),
                    StatusCode::BAD_REQUEST,
                    "{route}?{query}"
                );
            }
            let response = client.get(format!("{url}{route}")).send().await.unwrap();
            assert_eq!(response.status(), StatusCode::INTERNAL_SERVER_ERROR);
            assert_eq!(response.text().await.unwrap(), "usage reader failed");
        }
        server.abort();
    }
}
