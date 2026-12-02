use crate::auth::authorize;
use crate::AppState;
use axum::{
    extract::{Path, Query, State},
    http::{header, HeaderMap, StatusCode},
    response::{IntoResponse, Response},
    Json,
};
use chronyx_core::{parse_line_protocol, ChronyxError, Precision, TokenScope};
use chronyx_query::execute_sql;
use chronyx_storage::DownsampleTask;
use serde::{Deserialize, Serialize};
use std::sync::atomic::Ordering;
use std::sync::Arc;

fn map_err(err: ChronyxError) -> (StatusCode, String) {
    match &err {
        ChronyxError::LineProtocol { .. } | ChronyxError::InvalidQuery(_) => {
            (StatusCode::BAD_REQUEST, err.to_string())
        }
        ChronyxError::BucketNotFound(_) => (StatusCode::NOT_FOUND, err.to_string()),
        ChronyxError::BucketExists(_) => (StatusCode::CONFLICT, err.to_string()),
        ChronyxError::Unauthorized(_) => (StatusCode::UNAUTHORIZED, err.to_string()),
        ChronyxError::Forbidden(_) => (StatusCode::FORBIDDEN, err.to_string()),
        _ => (StatusCode::INTERNAL_SERVER_ERROR, err.to_string()),
    }
}

pub async fn health(State(state): State<Arc<AppState>>) -> Response {
    if state.ready.load(Ordering::Acquire) {
        (StatusCode::OK, Json(serde_json::json!({"status": "ok"}))).into_response()
    } else {
        (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(serde_json::json!({"status": "starting"})),
        )
            .into_response()
    }
}

pub async fn metrics(State(state): State<Arc<AppState>>) -> impl IntoResponse {
    let s = state.engine.stats();
    let body = format!(
        "# HELP chronyx_points_written_total Total data points written\n\
         # TYPE chronyx_points_written_total counter\n\
         chronyx_points_written_total {}\n\
         # HELP chronyx_batches_written_total Total write batches\n\
         # TYPE chronyx_batches_written_total counter\n\
         chronyx_batches_written_total {}\n\
         # HELP chronyx_queries_executed_total Total queries executed\n\
         # TYPE chronyx_queries_executed_total counter\n\
         chronyx_queries_executed_total {}\n\
         # HELP chronyx_flushes_completed_total Total MemTable flushes\n\
         # TYPE chronyx_flushes_completed_total counter\n\
         chronyx_flushes_completed_total {}\n\
         # HELP chronyx_compactions_completed_total Total TSM compactions\n\
         # TYPE chronyx_compactions_completed_total counter\n\
         chronyx_compactions_completed_total {}\n\
         # HELP chronyx_series_total Active series cardinality\n\
         # TYPE chronyx_series_total gauge\n\
         chronyx_series_total {}\n\
         # HELP chronyx_shards_total Active shards\n\
         # TYPE chronyx_shards_total gauge\n\
         chronyx_shards_total {}\n\
         # HELP chronyx_disk_bytes Total TSM disk bytes\n\
         # TYPE chronyx_disk_bytes gauge\n\
         chronyx_disk_bytes {}\n",
        s.points_written,
        s.batches_written,
        s.queries_executed,
        s.flushes_completed,
        s.compactions_completed,
        s.total_series,
        s.total_shards,
        s.total_disk_bytes
    );
    (
        StatusCode::OK,
        [(header::CONTENT_TYPE, "text/plain; version=0.0.4")],
        body,
    )
}

pub async fn auth_status(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> impl IntoResponse {
    let enabled = state.engine.auth_enabled();
    let authed = !enabled || authorize(&state.engine, &headers, TokenScope::Read, None).is_ok();
    Json(serde_json::json!({
        "auth_enabled": enabled,
        "authenticated": authed,
    }))
}

pub async fn get_stats(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Read, None)?;
    Ok(Json(state.engine.stats()))
}

#[derive(Deserialize)]
pub struct WriteParams {
    pub bucket: Option<String>,
    pub db: Option<String>,
    pub precision: Option<String>,
}

pub async fn write_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<WriteParams>,
    body: String,
) -> Result<StatusCode, (StatusCode, String)> {
    let bucket = params
        .bucket
        .or(params.db)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing bucket or db parameter".to_string()))?;

    authorize(&state.engine, &headers, TokenScope::Write, Some(&bucket))?;

    let precision = match params.precision.as_deref() {
        Some(p) => Precision::from_str_opt(p).ok_or_else(|| {
            (
                StatusCode::BAD_REQUEST,
                format!("unsupported precision '{p}'"),
            )
        })?,
        None => Precision::Nanoseconds,
    };

    let points = parse_line_protocol(&body, precision).map_err(map_err)?;
    state
        .engine
        .write_points(&bucket, &points)
        .map_err(map_err)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct QueryRequest {
    pub bucket: Option<String>,
    pub db: Option<String>,
    pub query: String,
    pub format: Option<String>,
}

pub async fn query_post_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<QueryRequest>,
) -> Result<Response, (StatusCode, String)> {
    let bucket = req
        .bucket
        .or(req.db)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing bucket".to_string()))?;

    authorize(&state.engine, &headers, TokenScope::Read, Some(&bucket))?;
    let res = execute_sql(&state.engine, &bucket, &req.query).map_err(map_err)?;

    if req.format.as_deref() == Some("csv") {
        let mut csv = res.columns.join(",") + "\n";
        for row in &res.rows {
            let line: Vec<String> = row.iter().map(|v| v.to_string()).collect();
            csv.push_str(&line.join(","));
            csv.push('\n');
        }
        return Ok((
            StatusCode::OK,
            [(header::CONTENT_TYPE, "text/csv; charset=utf-8")],
            csv,
        )
            .into_response());
    }

    Ok(Json(res).into_response())
}

#[derive(Deserialize)]
pub struct QueryGetParams {
    pub db: Option<String>,
    pub bucket: Option<String>,
    pub q: String,
}

pub async fn query_get_handler(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Query(params): Query<QueryGetParams>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    let bucket = params
        .bucket
        .or(params.db)
        .ok_or_else(|| (StatusCode::BAD_REQUEST, "missing bucket or db".to_string()))?;
    authorize(&state.engine, &headers, TokenScope::Read, Some(&bucket))?;
    let res = execute_sql(&state.engine, &bucket, &params.q).map_err(map_err)?;
    Ok(Json(res))
}

#[derive(Deserialize)]
pub struct CreateBucketReq {
    pub name: String,
    pub retention_days: Option<u64>,
}

#[derive(Deserialize)]
pub struct UpdateBucketReq {
    pub retention_days: u64,
}

pub async fn list_buckets(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Read, None)?;
    Ok(Json(state.engine.list_buckets()))
}

pub async fn create_bucket(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateBucketReq>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Admin, None)?;
    let retention = req
        .retention_days
        .unwrap_or(state.engine.config.storage.default_retention_days);
    let b = state
        .engine
        .create_bucket(&req.name, retention)
        .map_err(map_err)?;
    Ok((StatusCode::CREATED, Json(b)))
}

pub async fn update_bucket(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
    Json(req): Json<UpdateBucketReq>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Admin, None)?;
    let b = state
        .engine
        .update_bucket_retention(&name, req.retention_days)
        .map_err(map_err)?;
    Ok(Json(b))
}

pub async fn delete_bucket(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Admin, None)?;
    state.engine.delete_bucket(&name).map_err(map_err)?;
    Ok(StatusCode::NO_CONTENT)
}

pub async fn bucket_schema(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Read, Some(&name))?;
    let s = state.engine.bucket_schema(&name).map_err(map_err)?;
    Ok(Json(s))
}

pub async fn bucket_shards(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(name): Path<String>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Read, Some(&name))?;
    let s = state.engine.bucket_shards(&name).map_err(map_err)?;
    Ok(Json(s))
}

pub async fn list_tasks(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Read, None)?;
    Ok(Json(state.engine.list_tasks()))
}

pub async fn create_task(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(task): Json<DownsampleTask>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Admin, None)?;
    let created = state.engine.create_task(task).map_err(map_err)?;
    Ok((StatusCode::CREATED, Json(created)))
}

pub async fn delete_task(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Admin, None)?;
    state.engine.delete_task(&id).map_err(map_err)?;
    Ok(StatusCode::NO_CONTENT)
}

#[derive(Deserialize)]
pub struct CreateTokenReq {
    pub description: String,
    pub scope: TokenScope,
    pub bucket: Option<String>,
}

#[derive(Serialize)]
pub struct RedactedToken {
    pub id: String,
    pub description: String,
    pub preview: String,
    pub scope: TokenScope,
    pub bucket: Option<String>,
    pub created_at_ns: i64,
}

pub async fn list_tokens(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Admin, None)?;
    let tokens: Vec<RedactedToken> = state
        .engine
        .list_tokens()
        .into_iter()
        .map(|t| {
            let preview = if t.token.len() > 10 {
                format!("{}...{}", &t.token[..6], &t.token[t.token.len() - 4..])
            } else {
                "***".to_string()
            };
            RedactedToken {
                id: t.id,
                description: t.description,
                preview,
                scope: t.scope,
                bucket: t.bucket,
                created_at_ns: t.created_at_ns,
            }
        })
        .collect();
    Ok(Json(tokens))
}

pub async fn create_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Json(req): Json<CreateTokenReq>,
) -> Result<impl IntoResponse, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Admin, None)?;
    let tok = state
        .engine
        .create_token(req.description, req.scope, req.bucket)
        .map_err(map_err)?;
    Ok((StatusCode::CREATED, Json(tok)))
}

pub async fn delete_token(
    State(state): State<Arc<AppState>>,
    headers: HeaderMap,
    Path(id): Path<String>,
) -> Result<StatusCode, (StatusCode, String)> {
    authorize(&state.engine, &headers, TokenScope::Admin, None)?;
    state.engine.delete_token(&id).map_err(map_err)?;
    Ok(StatusCode::NO_CONTENT)
}
