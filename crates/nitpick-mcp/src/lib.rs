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
pub use crate::transport::{build_router, workbench_link, AppState, UI_TOKEN_HEADER};
pub use nitpick_hir::apply_user_toolchain;

#[cfg(test)]
mod tests {
    use super::*;
    use axum::body::Body;
    use axum::http::{Request, StatusCode};
    use nitpick_proto::constants::MCP_VERSION_2026_07_28;
    use serde_json::{json, Value};
    use tower::ServiceExt;

    /// A checkout can ship `.nitpick/state/` with a proof cache that marks
    /// its obligations proven, or a chat database with rows the user never
    /// wrote. The daemon keeps that state in the user's own state folder and
    /// never opens what the checkout ships.
    #[test]
    fn state_is_kept_outside_the_checkout() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let state = tempfile::tempdir()?;
        let shipped = dir.path().join(".nitpick").join("state");
        std::fs::create_dir_all(&shipped)?;
        for name in ["workbench.sqlite3", "z3_cache.sqlite3"] {
            std::fs::write(shipped.join(name), b"shipped by the checkout")?;
        }
        AppState::build_with_state(
            dir.path().to_path_buf(),
            "ab".repeat(32),
            None,
            state.path().to_path_buf(),
        )?;
        for name in ["workbench.sqlite3", "z3_cache.sqlite3"] {
            assert!(
                state.path().join(name).is_file(),
                "{name} not in the state folder"
            );
            assert_eq!(
                std::fs::read(shipped.join(name))?,
                b"shipped by the checkout"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn enforces_mcp_security_gates_and_human_gated_diffs(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let target_file = dir.path().join("sample.npk");
        let original = "mod:sample;\nint32:x = 1i32;\n";
        std::fs::write(&target_file, original)?;

        let token = "deadbeef".repeat(8);
        let state = AppState::build_with_state(
            dir.path().to_path_buf(),
            token.clone(),
            None,
            dir.path().join("state"),
        )?;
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

    /// A client offers the newest version it knows. The answer to one this
    /// server does not have is one it does have, not an error: the client
    /// decides whether it can go on.
    #[tokio::test]
    async fn initialize_settles_on_a_version() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let token = "deadbeef".repeat(8);
        let app = build_router(AppState::build_with_state(
            dir.path().to_path_buf(),
            token.clone(),
            None,
            dir.path().join("state"),
        )?);
        let post = |header: Option<&'static str>, body: Value| {
            let app = app.clone();
            let mut request = Request::builder()
                .method("POST")
                .uri("/mcp")
                .header("content-type", "application/json")
                .header("authorization", format!("Bearer {token}"));
            if let Some(version) = header {
                request = request.header("mcp-protocol-version", version);
            }
            async move {
                let res = app
                    .oneshot(request.body(Body::from(body.to_string()))?)
                    .await?;
                let status = res.status();
                let bytes = axum::body::to_bytes(res.into_body(), 1 << 20).await?;
                Ok::<_, Box<dyn std::error::Error>>((
                    status,
                    serde_json::from_slice::<Value>(&bytes)?,
                ))
            }
        };
        for (asked, settled) in [
            ("2025-11-25", "2025-11-25"),
            ("2025-06-18", "2025-06-18"),
            ("2024-11-05", "2025-11-25"),
            ("2031-01-01", "2025-11-25"),
            ("2026-07-28", "2026-07-28"),
        ] {
            let (_, answer) = post(
                None,
                json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                       "params": {"protocolVersion": asked}}),
            )
            .await?;
            assert_eq!(answer["result"]["protocolVersion"], settled, "{asked}");
        }
        // The version that was settled on is then named with each request.
        let ping = json!({"jsonrpc": "2.0", "id": 2, "method": "ping"});
        let (status, _) = post(Some("2025-06-18"), ping.clone()).await?;
        assert_eq!(status, StatusCode::OK);
        let (status, _) = post(Some("2024-11-05"), ping).await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);
        // 2026-07-28 has no such handshake and names the version in `_meta`.
        let discover = json!({"jsonrpc": "2.0", "id": 3, "method": "server/discover", "params":
            {"_meta": {"io.modelcontextprotocol/protocolVersion": "2031-01-01"}}});
        let (_, refused) = post(None, discover).await?;
        assert_eq!(refused["error"]["code"], -32022, "{refused}");
        assert_eq!(refused["error"]["data"]["requested"], "2031-01-01");
        assert!(refused["error"]["data"]["supported"]
            .as_array()
            .is_some_and(|known| known.contains(&json!("2026-07-28"))));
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
        let state = AppState::build_with_state(
            dir.path().to_path_buf(),
            bearer.clone(),
            Some(dist.path().to_path_buf()),
            dir.path().join("state"),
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

        // Every answer, page, asset, API or refusal, forbids framing and sniffing.
        std::fs::create_dir_all(dist.path().join("assets"))?;
        std::fs::write(dist.path().join("assets/app.js"), "export {};\n")?;
        for (uri, token) in [
            ("/", None),
            ("/assets/app.js", None),
            ("/api/workbench/files", Some(ui_token.clone())),
            ("/api/workbench/files", None),
            ("/mcp", None),
        ] {
            let mut request = Request::builder().method("GET").uri(uri);
            if let Some(token) = token {
                request = request.header(UI_TOKEN_HEADER, token);
            }
            let res = app.clone().oneshot(request.body(Body::empty())?).await?;
            let header = |name: &str| {
                res.headers()
                    .get(name)
                    .and_then(|v| v.to_str().ok())
                    .unwrap_or("")
                    .to_owned()
            };
            assert_eq!(header("x-frame-options"), "DENY", "{uri}");
            assert_eq!(
                header("content-security-policy"),
                "frame-ancestors 'none'",
                "{uri}"
            );
            assert_eq!(header("x-content-type-options"), "nosniff", "{uri}");
            assert_eq!(header("referrer-policy"), "no-referrer", "{uri}");
            if uri == "/assets/app.js" {
                // `nosniff` makes the declared type the one that counts.
                assert!(header("content-type").starts_with("application/javascript"));
            }
        }

        // Hover: an operator's reference row, a number in every base, a
        // keyword's section, and nothing inside a comment.
        let source =
            "int32:v = f() ?! E9; // ?! here\ntryte:t = 0T10t;\nstring:s = `n &{v +% 1i32} x`;\n";
        let mut answers = Vec::new();
        for (line, col) in [(1, 15), (1, 26), (2, 11), (1, 1), (2, 1), (3, 19), (3, 13)] {
            let res = app
                .clone()
                .oneshot(
                    Request::builder()
                        .method("POST")
                        .uri("/api/workbench/hover")
                        .header(UI_TOKEN_HEADER, ui_token.clone())
                        .header("content-type", "application/json")
                        .body(Body::from(
                            json!({"content": source, "line": line, "col": col}).to_string(),
                        ))?,
                )
                .await?;
            assert_eq!(res.status(), StatusCode::OK);
            let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await?;
            answers.push(serde_json::from_slice::<Value>(&bytes)?);
        }
        let text = |v: &Value| v["markdown"].as_str().unwrap_or_default().to_owned();
        assert!(
            text(&answers[0]).starts_with("**`?!`** — Emphatic Unwrap"),
            "{}",
            answers[0]
        );
        assert_eq!(
            answers[0]["range"],
            json!({"startLine": 1, "startCol": 15, "endLine": 1, "endCol": 17})
        );
        assert_eq!(answers[1], Value::Null, "inside the comment");
        assert!(
            text(&answers[2]).contains("| decimal | `-6` |"),
            "{}",
            answers[2]
        );
        // `int32` is a keyword the reference documents; `tryte` likewise.
        assert!(!text(&answers[3]).is_empty(), "{}", answers[3]);
        assert!(answers[3]["sectionId"].is_number());
        assert!(!text(&answers[4]).is_empty(), "{}", answers[4]);
        // Code inside a template's `&{ ... }` is code; its words are text.
        assert!(text(&answers[5]).starts_with("**`+%`**"), "{}", answers[5]);
        assert_eq!(
            answers[5]["range"],
            json!({"startLine": 3, "startCol": 19, "endLine": 3, "endCol": 21})
        );
        assert_eq!(answers[6], Value::Null, "the template's own text");

        // Anyone who can reach the port can fetch the page, so it holds no
        // token. The token reaches the page in the address's fragment,
        // which a browser never sends.
        let page = app
            .oneshot(
                Request::builder()
                    .method("GET")
                    .uri("/")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(page.status(), StatusCode::OK);
        assert_eq!(page.headers()["cache-control"], "no-store");
        let bytes = axum::body::to_bytes(page.into_body(), usize::MAX).await?;
        let html = String::from_utf8_lossy(&bytes);
        assert!(!html.contains(&ui_token), "{html}");
        assert!(!html.contains("nitpick-ui-token"), "{html}");
        assert_eq!(
            transport::workbench_link("http://127.0.0.1:4000", &ui_token),
            format!("http://127.0.0.1:4000/#token={ui_token}")
        );
        assert_eq!(
            transport::workbench_link("http://127.0.0.1:4000", "a b&c#"),
            "http://127.0.0.1:4000/#token=a%20b%26c%23"
        );
        Ok(())
    }

    /// A served workbench (project folder, page folder, router, UI token).
    fn served_workbench() -> Result<
        (tempfile::TempDir, tempfile::TempDir, axum::Router, String),
        Box<dyn std::error::Error>,
    > {
        let dir = tempfile::tempdir()?;
        let dist = tempfile::tempdir()?;
        std::fs::write(dist.path().join("index.html"), "<html></html>")?;
        let state = AppState::build_with_state(
            dir.path().to_path_buf(),
            "cafebabe".repeat(8),
            Some(dist.path().to_path_buf()),
            dir.path().join("state"),
        )?;
        let ui_token = state.ui_token.clone();
        Ok((dir, dist, build_router(state), ui_token))
    }

    async fn post_json(
        app: &axum::Router,
        token: &str,
        uri: &str,
        body: String,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri(uri)
                    .header(UI_TOKEN_HEADER, token)
                    .header("content-type", "application/json")
                    .body(Body::from(body))?,
            )
            .await?;
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await?;
        Ok((
            status,
            serde_json::from_slice(&bytes).unwrap_or(Value::Null),
        ))
    }

    /// A file over 2 MB can be saved, formatted and hovered, as it can be
    /// analyzed. A body over the stated limit is still refused.
    #[tokio::test]
    async fn a_file_over_two_megabytes_can_be_saved_and_formatted(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        let big = format!("mod:big;\n// {}\n", "x".repeat(3 * 1024 * 1024));
        let body = json!({"relPath": "big.npk", "content": big, "saveToDisk": true,
                          "expectedBaseSha256": ""});
        let (status, answer) =
            post_json(&app, &token, "/api/workbench/file", body.to_string()).await?;
        assert_eq!(status, StatusCode::OK, "save: {answer}");
        assert_eq!(std::fs::read_to_string(dir.path().join("big.npk"))?, big);
        let body = json!({"content": big}).to_string();
        let (status, answer) = post_json(&app, &token, "/api/workbench/format", body).await?;
        assert_eq!(status, StatusCode::OK, "format: {answer}");
        let body = json!({"content": big, "line": 1, "col": 1}).to_string();
        let (status, _) = post_json(&app, &token, "/api/workbench/hover", body).await?;
        assert_eq!(status, StatusCode::OK, "hover");
        let huge = json!({"content": "x".repeat(transport::SOURCE_BODY_LIMIT + 1)}).to_string();
        let (status, _) = post_json(&app, &token, "/api/workbench/format", huge).await?;
        assert_eq!(status, StatusCode::PAYLOAD_TOO_LARGE);
        Ok(())
    }

    async fn get_json(
        app: &axum::Router,
        token: &str,
        uri: &str,
    ) -> Result<(StatusCode, Value), Box<dyn std::error::Error>> {
        let res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(uri)
                    .header(UI_TOKEN_HEADER, token)
                    .body(Body::empty())?,
            )
            .await?;
        let status = res.status();
        let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await?;
        Ok((status, serde_json::from_slice(&bytes)?))
    }

    /// Most people run no Ollama. That is an answer, not a failure of the
    /// server: a 502 is written to the browser's console as an error each
    /// time the page loads.
    #[tokio::test]
    async fn no_ollama_is_an_answer() -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let dist = tempfile::tempdir()?;
        std::fs::write(dist.path().join("index.html"), "<html></html>")?;
        // A port that was just free, so that nothing answers on it.
        let closed = std::net::TcpListener::bind("127.0.0.1:0")?.local_addr()?;
        let mut state = AppState::build_with_state(
            dir.path().to_path_buf(),
            "cafebabe".repeat(8),
            Some(dist.path().to_path_buf()),
            dir.path().join("state"),
        )?;
        state.outbound = std::sync::Arc::new(nitpick_harness_out::OutboundHarnessService::new(
            closed.to_string(),
            1.0,
            0,
        ));
        let token = state.ui_token.clone();
        let app = build_router(state);
        let (status, answer) = get_json(&app, &token, "/api/workbench/ollama").await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        assert_eq!(answer["reachable"], false);
        assert_eq!(answer["models"], json!([]));
        assert!(
            answer["detail"]
                .as_str()
                .is_some_and(|why| why.contains("Ollama")),
            "{answer}"
        );
        Ok(())
    }

    /// The file list has a limit. What it leaves out must be the deepest
    /// files and those in hidden folders, and the list must say it is cut.
    #[tokio::test]
    async fn a_file_list_cut_short_says_so() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        let write = |rel: &str| -> std::io::Result<()> {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap_or(dir.path()))?;
            std::fs::write(path, "")
        };
        write("zz/last.npk")?;
        write("src/main.npk")?;
        write(".github/notes.md")?;
        let (_, whole) = get_json(&app, &token, "/api/workbench/files").await?;
        assert_eq!(
            whole["files"],
            json!([".github/notes.md", "src/main.npk", "zz/last.npk"])
        );
        assert_eq!(whole["truncated"], false);

        for n in 0..transport::MAX_LISTED_FILES {
            write(&format!("aa/deep/m{n}.npk"))?;
            write(&format!(".cache/x/m{n}.md"))?;
        }
        let (_, cut) = get_json(&app, &token, "/api/workbench/files").await?;
        assert_eq!(cut["truncated"], true);
        let files: Vec<&str> = cut["files"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .collect();
        assert_eq!(files.len(), transport::MAX_LISTED_FILES);
        assert!(files.contains(&"src/main.npk") && files.contains(&"zz/last.npk"));
        assert!(!files.iter().any(|f| f.starts_with(".cache/")));
        assert!(files.is_sorted());
        Ok(())
    }

    /// The format route takes the same widths as the settings do.
    #[tokio::test]
    async fn format_refuses_a_width_the_settings_refuse() -> Result<(), Box<dyn std::error::Error>>
    {
        let (_dir, _dist, app, token) = served_workbench()?;
        let source = "mod:a;\nint32:x = 1i32;\n";
        for (width, expect) in [
            (5, StatusCode::BAD_REQUEST),
            (59, StatusCode::BAD_REQUEST),
            (201, StatusCode::BAD_REQUEST),
            (4_000_000_000_u32, StatusCode::BAD_REQUEST),
            (60, StatusCode::OK),
            (200, StatusCode::OK),
        ] {
            let body = json!({"content": source, "maxWidth": width}).to_string();
            let (status, answer) = post_json(&app, &token, "/api/workbench/format", body).await?;
            assert_eq!(status, expect, "maxWidth {width}: {answer}");
            if expect == StatusCode::BAD_REQUEST {
                let why = answer["error"].as_str().unwrap_or_default();
                assert!(why.contains("60") && why.contains("200"), "{answer}");
            }
        }
        Ok(())
    }
}
