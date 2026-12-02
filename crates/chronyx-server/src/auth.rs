use axum::http::{HeaderMap, StatusCode};
use chronyx_core::TokenScope;
use chronyx_storage::StorageEngine;

pub fn authorize(
    engine: &StorageEngine,
    headers: &HeaderMap,
    required_scope: TokenScope,
    bucket: Option<&str>,
) -> Result<(), (StatusCode, String)> {
    if !engine.auth_enabled() {
        return Ok(());
    }

    let raw = headers
        .get(axum::http::header::AUTHORIZATION)
        .and_then(|v| v.to_str().ok())
        .and_then(|s| {
            s.strip_prefix("Token ")
                .or_else(|| s.strip_prefix("Bearer "))
        })
        .ok_or_else(|| {
            (
                StatusCode::UNAUTHORIZED,
                "missing or invalid Authorization header".to_string(),
            )
        })?;

    let token = engine.validate_token(raw).ok_or_else(|| {
        (
            StatusCode::UNAUTHORIZED,
            "invalid API token".to_string(),
        )
    })?;

    let scope_ok = match (token.scope, required_scope) {
        (TokenScope::Admin, _) => true,
        (TokenScope::Write, TokenScope::Write) => true,
        (TokenScope::Read, TokenScope::Read) => true,
        _ => false,
    };

    if !scope_ok {
        return Err((
            StatusCode::FORBIDDEN,
            "token lacks required scope".to_string(),
        ));
    }

    if let (Some(tok_bucket), Some(req_bucket)) = (&token.bucket, bucket) {
        if tok_bucket != req_bucket {
            return Err((
                StatusCode::FORBIDDEN,
                format!("token not authorized for bucket '{req_bucket}'"),
            ));
        }
    }

    Ok(())
}
