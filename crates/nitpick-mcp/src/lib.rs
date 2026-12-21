#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod auth;
pub mod catalog;
pub mod doctor;
pub mod tools;
pub mod transport;

pub use crate::auth::{
    generate_ephemeral_token_hex, remove_session_and_token_files, validate_loopback_bind,
    write_session_and_token_files,
};
pub use crate::transport::{build_router, AppState, UI_TOKEN_HEADER};
pub use nitpick_hir::apply_user_toolchain;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use nitpick_proto::constants::MCP_VERSION_2026_07_28;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    #[tokio::test]
    async fn enforces_mcp_security_gates_and_human_gated_diffs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let target_file = dir.path().join("sample.npk");
        let original = "mod:sample;\nint32:x = 1i32;\n";
        std::fs::write(&target_file, original)?;

        let token = "deadbeef".repeat(8);
        let state = AppState::build(dir.path().to_path_buf(), token.clone(), None)?;
        let app = build_router(state);

        // 1. GET /mcp -> 405
        let res_get = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/mcp")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(res_get.status(), StatusCode::METHOD_NOT_ALLOWED);

        // 2. Evil Origin -> 403
        let res_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("origin", "https://evil.example")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                    ))?,
            )
            .await?;
        assert_eq!(res_origin.status(), StatusCode::FORBIDDEN);

        // 3. Missing bearer token -> 401
        let res_unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":1,"method":"tools/list"}"#,
                    ))?,
            )
            .await?;
        assert_eq!(res_unauth.status(), StatusCode::UNAUTHORIZED);

        // 4. Header-vs-body mismatch -> 400 / -32020
        let res_mismatch = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .header("mcp-protocol-version", MCP_VERSION_2026_07_28)
                    .header("mcp-method", "tools/call")
                    .header("mcp-name", "wrong.tool")
                    .body(Body::from(
                        r#"{"jsonrpc":"2.0","id":2,"method":"tools/call","params":{"name":"ide.chat.list_threads","arguments":{}}}"#,
                    ))?,
            )
            .await?;
        assert_eq!(res_mismatch.status(), StatusCode::BAD_REQUEST);

        // 5. Disallowed shell injection in nitpick.build.run_gated rejected
        let res_inj = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .body(Body::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": 3,
                            "method": "tools/call",
                            "params": {
                                "name": "nitpick.build.run_gated",
                                "arguments": { "action": "test", "testFilter": "x; rm -rf /" }
                            }
                        })
                        .to_string(),
                    ))?,
            )
            .await?;
        let inj_bytes = axum::body::to_bytes(res_inj.into_body(), 1024 * 64).await?;
        let inj_json: Value = serde_json::from_slice(&inj_bytes)?;
        assert!(inj_json.get("error").is_some());

        // 6. ide.chat.post_message + propose_diff leaves disk untouched!
        let base_sha = nitpick_wb_ipc::sha256_hex(original);
        let res_prop = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/mcp")
                    .header("content-type", "application/json")
                    .header("authorization", format!("Bearer {token}"))
                    .header("mcp-protocol-version", MCP_VERSION_2026_07_28)
                    .header("mcp-method", "tools/call")
                    .header("mcp-name", "ide.chat.propose_diff")
                    .body(Body::from(
                        json!({
                            "jsonrpc": "2.0",
                            "id": 4,
                            "method": "tools/call",
                            "params": {
                                "name": "ide.chat.propose_diff",
                                "arguments": {
                                    "agentBadge": "Neon · agy",
                                    "title": "Bump x",
                                    "rationaleMarkdown": "test",
                                    "hunks": [{
                                        "relPath": "sample.npk",
                                        "expectedBaseSha256": base_sha,
                                        "unifiedDiff": "@@ -2,1 +2,1 @@\n-int32:x = 1i32;\n+int32:x = 9i32;\n"
                                    }]
                                }
                            }
                        })
                        .to_string(),
                    ))?,
            )
            .await?;
        assert_eq!(res_prop.status(), StatusCode::OK);
        assert_eq!(std::fs::read_to_string(&target_file)?, original);

        // 7. Non-loopback bind refused
        assert!(auth::validate_loopback_bind("0.0.0.0".parse()?).is_err());
        assert!(auth::validate_loopback_bind("127.0.0.1".parse()?).is_ok());
        Ok(())
    }

    async fn get_files_status(
        app: axum::Router,
        token: Option<String>,
    ) -> Result<StatusCode, Box<dyn std::error::Error>> {
        let mut builder = Request::builder().method("GET").uri("/api/workbench/files");
        if let Some(t) = token {
            builder = builder.header(UI_TOKEN_HEADER, t);
        }
        Ok(app.oneshot(builder.body(Body::empty())?).await?.status())
    }

    #[tokio::test]
    async fn workbench_api_requires_the_ui_token_not_the_mcp_bearer(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        std::fs::write(dir.path().join("sample.npk"), "mod:sample;\n")?;
        let dist = tempfile::tempdir()?;
        std::fs::write(
            dist.path().join("index.html"),
            "<html><head><title>Anvil</title></head><body></body></html>",
        )?;
        let bearer = "cafebabe".repeat(8);
        let state = AppState::build(
            dir.path().to_path_buf(),
            bearer.clone(),
            Some(dist.path().to_path_buf()),
        )?;
        let ui_token = state.ui_token.clone();
        assert_ne!(ui_token, bearer);
        let app = build_router(state);

        // No token, and the MCP bearer presented as the UI token: both refused.
        assert_eq!(
            get_files_status(app.clone(), None).await?,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            get_files_status(app.clone(), Some(bearer)).await?,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            get_files_status(app.clone(), Some(ui_token.clone())).await?,
            StatusCode::OK
        );

        // The served page carries the token the API then accepts.
        let page = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(page.status(), StatusCode::OK);
        let bytes = axum::body::to_bytes(page.into_body(), usize::MAX).await?;
        let html = String::from_utf8_lossy(&bytes);
        assert!(
            html.contains(&format!(
                "<meta name=\"nitpick-ui-token\" content=\"{ui_token}\">"
            )),
            "{html}"
        );
        Ok(())
    }
}
