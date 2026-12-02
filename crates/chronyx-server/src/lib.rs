pub mod auth;
pub mod routes;
pub mod ui;

use axum::{
    extract::DefaultBodyLimit,
    routing::{delete, get, patch, post},
    Router,
};
use chronyx_core::{ChronyxConfig, Result, WalFsyncMode};
use chronyx_storage::StorageEngine;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::Arc;
use std::time::Duration;
use tower_http::cors::CorsLayer;
use tower_http::decompression::RequestDecompressionLayer;
use tower_http::trace::TraceLayer;

pub struct AppState {
    pub engine: Arc<StorageEngine>,
    pub ready: AtomicBool,
}

pub fn build_router(state: Arc<AppState>, max_body_bytes: usize) -> Router {
    Router::new()
        .route("/health", get(routes::health))
        .route("/metrics", get(routes::metrics))
        .route("/write", post(routes::write_handler))
        .route("/query", get(routes::query_get_handler))
        .route("/api/v2/write", post(routes::write_handler))
        .route("/api/v2/query", post(routes::query_post_handler))
        .route("/api/v2/auth/status", get(routes::auth_status))
        .route("/api/v2/stats", get(routes::get_stats))
        .route(
            "/api/v2/buckets",
            get(routes::list_buckets).post(routes::create_bucket),
        )
        .route(
            "/api/v2/buckets/{name}",
            patch(routes::update_bucket).delete(routes::delete_bucket),
        )
        .route("/api/v2/buckets/{name}/schema", get(routes::bucket_schema))
        .route("/api/v2/buckets/{name}/shards", get(routes::bucket_shards))
        .route(
            "/api/v2/tasks",
            get(routes::list_tasks).post(routes::create_task),
        )
        .route("/api/v2/tasks/{id}", delete(routes::delete_task))
        .route(
            "/api/v2/tokens",
            get(routes::list_tokens).post(routes::create_token),
        )
        .route("/api/v2/tokens/{id}", delete(routes::delete_token))
        .fallback(ui::static_handler)
        .layer(DefaultBodyLimit::max(max_body_bytes))
        .layer(RequestDecompressionLayer::new())
        .layer(CorsLayer::permissive())
        .layer(TraceLayer::new_for_http())
        .with_state(state)
}

pub async fn serve(config: ChronyxConfig) -> Result<()> {
    let bind_addr = config.server.bind_address.clone();
    let max_body = config.server.max_body_bytes;
    let fsync_mode = config.storage.wal_fsync_mode;
    let fsync_ms = config.storage.wal_fsync_interval_ms.max(10);

    let engine = Arc::new(StorageEngine::open(config)?);
    let state = Arc::new(AppState {
        engine: engine.clone(),
        ready: AtomicBool::new(true),
    });

    if fsync_mode == WalFsyncMode::Periodic {
        let eng = engine.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_millis(fsync_ms));
            loop {
                interval.tick().await;
                let _ = eng.sync_all_wals();
            }
        });
    }

    {
        let eng = engine.clone();
        tokio::spawn(async move {
            let mut interval = tokio::time::interval(Duration::from_secs(60));
            loop {
                interval.tick().await;
                let _ = eng.compact_all();
                let _ = eng.reap_expired_shards();
            }
        });
    }

    let app = build_router(state.clone(), max_body);
    let listener = tokio::net::TcpListener::bind(&bind_addr).await?;
    tracing::info!("Chronyx listening on http://{bind_addr}");

    axum::serve(listener, app)
        .with_graceful_shutdown(shutdown_signal(state))
        .await?;

    tracing::info!("Flushing MemTables and shutting down cleanly...");
    engine.flush_all()?;
    Ok(())
}

async fn shutdown_signal(state: Arc<AppState>) {
    let ctrl_c = async {
        let _ = tokio::signal::ctrl_c().await;
    };
    #[cfg(unix)]
    let terminate = async {
        if let Ok(mut sig) =
            tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate())
        {
            sig.recv().await;
        }
    };
    #[cfg(not(unix))]
    let terminate = std::future::pending::<()>();

    tokio::select! {
        _ = ctrl_c => {},
        _ = terminate => {},
    }
    state.ready.store(false, Ordering::Release);
    tracing::info!("Shutdown signal received");
}
