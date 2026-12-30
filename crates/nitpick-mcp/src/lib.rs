#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

pub mod auth;
pub mod catalog;
pub mod doctor;
mod drafts;
mod fs_ops;
mod git_ops;
mod names;
mod search;
pub mod terminal;
pub mod tools;
pub mod transport;

pub use crate::auth::{
    generate_ephemeral_token_hex, remove_session_and_token_files, validate_loopback_bind,
    write_session_and_token_files,
};
pub use crate::drafts::{Draft, DraftStore};
pub use crate::names::Names;
pub use crate::terminal::TerminalManager;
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
            get_files_status(app.clone(), Some(bearer.clone())).await?,
            StatusCode::UNAUTHORIZED
        );
        assert_eq!(
            get_files_status(app.clone(), Some(ui_token.clone())).await?,
            StatusCode::OK
        );
        // Nor does it open what the person has not saved yet.
        let drafts = "/api/workbench/drafts";
        for (token, expected) in [
            (&ui_token, StatusCode::OK),
            (&bearer, StatusCode::UNAUTHORIZED),
        ] {
            assert_eq!(get_json(&app, token, drafts).await?.0, expected);
        }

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
        let (dist, app, ui_token) = served_folder(dir.path())?;
        Ok((dir, dist, app, ui_token))
    }

    fn served_folder(
        folder: &std::path::Path,
    ) -> Result<(tempfile::TempDir, axum::Router, String), Box<dyn std::error::Error>> {
        let dist = tempfile::tempdir()?;
        std::fs::write(dist.path().join("index.html"), "<html></html>")?;
        let state = AppState::build_with_state(
            folder.to_path_buf(),
            "cafebabe".repeat(8),
            Some(dist.path().to_path_buf()),
            folder.join("state"),
        )?;
        let ui_token = state.ui_token.clone();
        Ok((dist, build_router(state), ui_token))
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

    /// What a page has not saved is there for the next one, until it is saved
    /// or thrown away, and two windows do not write over each other's.
    #[tokio::test]
    async fn an_unsaved_text_outlives_its_page() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        let uri = "/api/workbench/drafts";
        let hash = |text: &str| nitpick_wb_ipc::sha256_hex(text);
        std::fs::write(dir.path().join("a.npk"), "mod:a;\n")?;
        let keep = |rel: &str, text: &str, known: &str| {
            let body = json!({"relPath": rel, "baseSha256": hash("mod:a;\n"), "content": text,
                              "known": known});
            post_json(&app, &token, uri, body.to_string())
        };
        assert_eq!(get_json(&app, &token, uri).await?.1, json!({"drafts": []}));

        let (status, kept) = keep("a.npk", "mod:a;\n// mine\n", "").await?;
        let mine = hash("mod:a;\n// mine\n");
        assert_eq!((status, kept), (StatusCode::OK, json!({"sha256": mine})));
        let stored = json!({"relPath": "a.npk", "baseSha256": hash("mod:a;\n"),
                            "content": "mod:a;\n// mine\n", "sha256": mine});
        let listed = get_json(&app, &token, uri).await?.1;
        assert_eq!(listed, json!({"drafts": [stored]}));
        // The project's folder holds what was saved, and nothing else.
        assert_eq!(
            std::fs::read_to_string(dir.path().join("a.npk"))?,
            "mod:a;\n"
        );

        // A window that knows of no draft learns that there is one.
        let (status, refused) = keep("a.npk", "mod:a;\n// theirs\n", "").await?;
        assert_eq!(status, StatusCode::CONFLICT, "{refused}");
        assert_eq!(refused["stored"], *mine);
        assert!(refused["error"]
            .as_str()
            .is_some_and(|e| e.contains("a.npk")));
        let gone = delete(&app, &token, &format!("{uri}?relPath=a.npk&sha256=")).await?;
        assert_eq!(gone, StatusCode::CONFLICT);
        let (status, _) = keep("../a.npk", "x", "").await?;
        assert_eq!(status, StatusCode::BAD_REQUEST);

        // A save takes the draft of its text away, and no other one.
        let save = |text: &str, base: &str, draft: &str| {
            let body = json!({"relPath": "a.npk", "content": text, "saveToDisk": true,
                              "expectedBaseSha256": hash(base),
                              "draft": {"relPath": "a.npk", "sha256": draft}});
            post_json(&app, &token, "/api/workbench/file", body.to_string())
        };
        let (status, _) = save("mod:a;\n// theirs\n", "mod:a;\n", "").await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(
            get_json(&app, &token, uri).await?.1["drafts"],
            json!([stored])
        );
        // One that is refused leaves it.
        let (status, _) = save("mod:a;\n// mine\n", "mod:a;\n", &mine).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(
            get_json(&app, &token, uri).await?.1["drafts"],
            json!([stored])
        );
        let (status, _) = save("mod:a;\n// mine\n", "mod:a;\n// theirs\n", &mine).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(get_json(&app, &token, uri).await?.1["drafts"], json!([]));

        let (_, kept) = keep("new.npk", "", "").await?;
        let known = kept["sha256"].as_str().unwrap_or_default();
        let one = format!("{uri}?relPath=new.npk&sha256={known}");
        assert_eq!(delete(&app, &token, &one).await?, StatusCode::NO_CONTENT);
        assert_eq!(get_json(&app, &token, uri).await?.1["drafts"], json!([]));
        Ok(())
    }

    /// The settings say whether a save formats, and a file says whether it has
    /// the formatter's layout.
    #[tokio::test]
    async fn a_save_formats_where_the_settings_want_it() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        let format = |on_save: bool| {
            let body = json!({"content": "mod:a;\nint32:x=1i32;\n", "onSave": on_save});
            let (app, token) = (app.clone(), token.clone());
            async move { post_json(&app, &token, "/api/workbench/format", body.to_string()).await }
        };
        let (_, answer) = format(true).await?;
        assert_eq!(answer["formattedText"], "mod:a;\nint32:x = 1i32;\n");
        std::fs::create_dir(dir.path().join(".nitpick"))?;
        std::fs::write(
            dir.path().join(".nitpick/ide.toml"),
            "[formatter]\nformat_on_save = false\n",
        )?;
        let (status, answer) = format(true).await?;
        assert_eq!(
            (status, answer),
            (StatusCode::OK, json!({"changed": false}))
        );
        // Asked for by hand, it is done all the same.
        assert_eq!(format(false).await?.1["changed"], true);

        for (rel, text, formatted) in [
            ("neat.npk", "mod:neat;\nint32:x = 1i32;\n", json!(true)),
            ("other.npk", "mod:other;\nint32:x=1i32;\n", json!(false)),
            ("notes.md", "*  x\n", Value::Null),
        ] {
            std::fs::write(dir.path().join(rel), text)?;
            let uri = format!("/api/workbench/file?relPath={rel}");
            let (status, file) = get_json(&app, &token, &uri).await?;
            assert_eq!(status, StatusCode::OK, "{file}");
            assert_eq!(file["formatted"], formatted, "{rel}");
        }
        Ok(())
    }

    /// With a range, formatting answers what to change in those lines and
    /// leaves the others alone.
    #[tokio::test]
    async fn a_selection_is_formatted_on_its_own() -> Result<(), Box<dyn std::error::Error>> {
        let (_dir, _dist, app, token) = served_workbench()?;
        let content = "mod:a;\nint32:x=1i32;\nint32:y=2i32;\n";
        let ask = |line: u32| {
            let range = json!({"startLine": line, "startCol": 1, "endLine": line, "endCol": 13});
            json!({"content": content, "range": range}).to_string()
        };
        let (status, answer) = post_json(&app, &token, "/api/workbench/format", ask(2)).await?;
        assert_eq!(status, StatusCode::OK, "{answer}");
        let around = |col: u32| {
            json!({"newText": " ", "range":
                {"startLine": 2, "startCol": col, "endLine": 2, "endCol": col}})
        };
        assert_eq!(answer["edits"], json!([around(8), around(9)]));
        let (status, answer) = post_json(&app, &token, "/api/workbench/format", ask(1)).await?;
        assert_eq!((status, &answer["edits"]), (StatusCode::OK, &json!([])));
        Ok(())
    }

    /// The editor of the workbench asks what a language server is asked, of
    /// the text in its window, its other drafts and the project's files.
    #[tokio::test]
    async fn the_editor_follows_names_through_the_project() -> Result<(), Box<dyn std::error::Error>>
    {
        let (dir, _dist, app, token) = served_workbench()?;
        let util = "mod:util;\n// Twice a number.\npub func:twice = int32(int32:n) {\n    pass n + n;\n};\npub func:thrice = int32(int32:n) { pass n; };\n";
        std::fs::create_dir(dir.path().join("src"))?;
        std::fs::write(dir.path().join("src/util.npk"), util)?;
        let main = "mod:main;\nuse \"./util.npk\".{twice};\nfunc:main = int32() {\n    int32:four = raw twice(2i32);\n    exit four;\n};\n";
        std::fs::write(dir.path().join("src/main.npk"), "mod:main;\n")?;
        // A place is written as `file:line:column` and what is asked as an object.
        let ask = |rel: &str, text: &str, place: &str, more: Value| {
            let offset = text.find(place).unwrap_or(text.len());
            let line = text[..offset].matches('\n').count() + 1;
            let col = offset - text[..offset].rfind('\n').map_or(0, |at| at + 1) + 1;
            let mut body = json!({"relPath": rel, "content": text, "line": line, "col": col});
            for (key, value) in more.as_object().into_iter().flatten() {
                body[key] = value.clone();
            }
            let (app, token) = (app.clone(), token.clone());
            async move { post_json(&app, &token, "/api/workbench/names", body.to_string()).await }
        };
        let main_asks = |place: &'static str, more: Value| ask("src/main.npk", main, place, more);

        let (status, at) = main_asks("twice(2", json!({"ask": "definition"})).await?;
        assert_eq!(status, StatusCode::OK, "{at}");
        assert_eq!(
            at,
            json!({"places": [{
                "relPath": "src/util.npk",
                "range": {"startLine": 3, "startCol": 10, "endLine": 3, "endCol": 15},
                "line": "pub func:twice = int32(int32:n) {",
            }]})
        );
        let (_, at) = main_asks("twice(2", json!({"ask": "references"})).await?;
        let files: Vec<&Value> = at["places"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|p| &p["relPath"])
            .collect();
        assert_eq!(files, ["src/main.npk", "src/main.npk", "src/util.npk"]);

        let (_, call) = main_asks("2i32", json!({"ask": "signature"})).await?;
        assert_eq!(
            (&call["label"], &call["parameters"], &call["active"]),
            (
                &json!("pub func:twice = int32(int32:n)"),
                &json!([[23, 30]]),
                &json!(0)
            ),
            "{call}"
        );
        let (_, marked) = main_asks("four;", json!({"ask": "highlights"})).await?;
        assert_eq!(
            marked["highlights"],
            json!([
                {"range": {"startLine": 4, "startCol": 11, "endLine": 4, "endCol": 15}, "written": true},
                {"range": {"startLine": 5, "startCol": 10, "endLine": 5, "endCol": 14}, "written": false},
            ])
        );
        let (_, tree) = main_asks("", json!({"ask": "outline"})).await?;
        assert_eq!(tree["outline"][0]["name"], "main", "{tree}");
        assert_eq!(tree["outline"][0]["kind"], "function", "{tree}");

        let (_, names) = main_asks("", json!({"ask": "colours"})).await?;
        assert_eq!(
            names["colours"].as_array().map(|n| &n[n.len() - 3..]),
            Some(
                &[
                    json!([4, 11, 4, "variable", true, false]),
                    json!([4, 22, 5, "function", false, false]),
                    json!([5, 10, 4, "variable", false, false]),
                ][..]
            ),
            "{names}"
        );

        // A name that is not imported is offered with the import it needs.
        let typed = main.replace("exit four", "exit raw thri");
        let after = typed.replace("exit raw thri", "exit raw thri|");
        let (_, offered) = ask(
            "src/main.npk",
            &typed,
            "thri;",
            json!({"ask": "completion", "col": after.lines().nth(4).and_then(|l| l.find('|')).unwrap_or(0) + 1}),
        )
        .await?;
        let first = &offered["candidates"][0];
        assert_eq!(
            (&first["label"], &first["kind"], &first["import"]["newText"]),
            (&json!("thrice"), &json!("function"), &json!(", thrice")),
            "{offered}"
        );
        assert_eq!(
            offered["range"],
            json!({"startLine": 5, "startCol": 14, "endLine": 5, "endCol": 18})
        );

        // A rename answers with every file's edits and writes none of them.
        let (_, name) = main_asks("twice(2", json!({"ask": "renameable"})).await?;
        assert_eq!(name["name"], "twice", "{name}");
        let (_, renamed) =
            main_asks("twice(2", json!({"ask": "rename", "newName": "double"})).await?;
        let counts: Vec<(&Value, usize)> = renamed["files"]
            .as_array()
            .into_iter()
            .flatten()
            .map(|f| (&f["relPath"], f["edits"].as_array().map_or(0, Vec::len)))
            .collect();
        assert_eq!(
            counts,
            [(&json!("src/main.npk"), 2), (&json!("src/util.npk"), 1)]
        );
        assert_eq!(
            renamed["files"][0]["sha256"],
            nitpick_wb_ipc::sha256_hex(main)
        );
        assert_eq!(
            renamed["files"][1]["sha256"],
            nitpick_wb_ipc::sha256_hex(util)
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("src/util.npk"))?,
            util
        );
        for refused in [json!("pass"), json!("not a name")] {
            let (status, why) =
                main_asks("twice(2", json!({"ask": "rename", "newName": refused})).await?;
            assert_eq!(status, StatusCode::OK);
            assert!(why["refused"].as_str().is_some_and(|w| !w.is_empty()));
        }

        // Unsaved text of another file counts, and so does a file just saved.
        let draft = util.replace("twice", "doubled");
        let drafts = json!({"src/util.npk": draft});
        let (_, found) = ask(
            "",
            "",
            "",
            json!({"ask": "find", "query": "doub", "moduleDrafts": drafts}),
        )
        .await?;
        assert_eq!(found["found"][0]["name"], "doubled", "{found}");
        assert_eq!(found["found"][0]["relPath"], "src/util.npk", "{found}");
        assert_eq!(found["more"], false);
        let saved = json!({"relPath": "late.npk", "content": "mod:late;\nerror:Lately;\n",
                           "saveToDisk": true, "expectedBaseSha256": ""});
        let (status, _) = post_json(&app, &token, "/api/workbench/file", saved.to_string()).await?;
        assert_eq!(status, StatusCode::OK);
        let (_, found) = ask("", "", "", json!({"ask": "find", "query": "Lately"})).await?;
        assert_eq!(found["found"][0]["relPath"], "late.npk", "{found}");

        // The pointer shows how a name is declared, with its comment.
        let hover = json!({"relPath": "src/main.npk", "content": main, "line": 4, "col": 23});
        let (_, shown) = post_json(&app, &token, "/api/workbench/hover", hover.to_string()).await?;
        let text = shown["markdown"].as_str().unwrap_or_default();
        assert!(
            text.contains("pub func:twice = int32(int32:n)")
                && text.contains("Twice a number.")
                && text.contains("Declared in `src/util.npk`"),
            "{shown}"
        );
        assert_eq!(
            shown["range"],
            json!({"startLine": 4, "startCol": 22, "endLine": 4, "endCol": 27})
        );
        assert_eq!(shown["sectionId"], Value::Null);
        // Below the functions the language itself calls, what the reference
        // says about them, with the section to read on in.
        let failsafe = json!({"content": "func:failsafe = int32(Error:e) { exit 1i32; };", "line": 1, "col": 8});
        let (_, shown) =
            post_json(&app, &token, "/api/workbench/hover", failsafe.to_string()).await?;
        let text = shown["markdown"].as_str().unwrap_or_default();
        assert!(
            text.contains("Every program has exactly one `failsafe` function"),
            "{shown}"
        );
        assert!(shown["sectionId"].is_u64(), "{shown}");

        // Only files of the workspace can be asked about.
        for rel in ["../out.npk", "/etc/passwd", "notes.md"] {
            let (status, answer) = ask(rel, "", "", json!({"ask": "outline"})).await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "{rel}: {answer}");
            let drafts = json!({rel: "x"});
            let (status, _) = ask(
                "src/main.npk",
                main,
                "",
                json!({"ask": "outline", "moduleDrafts": drafts}),
            )
            .await?;
            assert_eq!(status, StatusCode::BAD_REQUEST, "draft {rel}");
        }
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

    async fn delete(
        app: &axum::Router,
        token: &str,
        uri: &str,
    ) -> Result<StatusCode, Box<dyn std::error::Error>> {
        let request = Request::builder()
            .method("DELETE")
            .uri(uri)
            .header(UI_TOKEN_HEADER, token);
        Ok(app
            .clone()
            .oneshot(request.body(Body::empty())?)
            .await?
            .status())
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

    /// Pictures and data come before `src` in the alphabet, and thousands of
    /// them took the place of the program.
    #[tokio::test]
    async fn other_files_do_not_crowd_out_the_program() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        let assets = dir.path().join("assets");
        std::fs::create_dir(&assets)?;
        for n in 0..=transport::MAX_LISTED_FILES {
            std::fs::write(assets.join(format!("{n}.png")), "")?;
        }
        std::fs::create_dir(dir.path().join("src"))?;
        std::fs::write(dir.path().join("src/main.npk"), "mod:main;\n")?;
        let (_, list) = get_json(&app, &token, "/api/workbench/files").await?;
        assert_eq!(list["truncated"], true);
        let files = list["files"].as_array().ok_or("no files")?;
        assert_eq!(files.len(), transport::MAX_LISTED_FILES + 1);
        assert!(files.contains(&json!("src/main.npk")));

        // A search says that it did not look everywhere.
        let ask = |query: &str| {
            let body = json!({ "query": query }).to_string();
            let (app, token) = (app.clone(), token.clone());
            async move { post_json(&app, &token, "/api/workbench/search", body).await }
        };
        let (_, found) = ask("mod:main").await?;
        assert_eq!(found["matches"][0]["relPath"], "src/main.npk");
        assert_eq!(found["incomplete"], true);
        std::fs::remove_dir_all(&assets)?;
        assert_eq!(ask("mod:main").await?.1["incomplete"], false);
        std::fs::write(dir.path().join("log.txt"), "line\n".repeat(500_000))?;
        assert_eq!(ask("mod:main").await?.1["incomplete"], true);
        std::fs::write(dir.path().join("log.txt"), vec![0; 2_500_000])?;
        assert_eq!(ask("mod:main").await?.1["incomplete"], false);
        Ok(())
    }

    /// What builds and package managers write is left out, and a folder of the
    /// project that is only called `build` is not.
    #[tokio::test]
    async fn the_file_list_leaves_out_what_tools_write() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        for rel in [
            "nitpick.toml",
            "src/main.npk",
            "src/build/steps.npk",
            "pkg/nitpick.toml",
            "pkg/lib.npk",
            "build/out.npk",
            "target/out.npk",
            "pkg/dist/out.npk",
            "src/node_modules/x/x.npk",
            ".nitpick/x.npk",
            ".git/x.md",
        ] {
            let path = dir.path().join(rel);
            std::fs::create_dir_all(path.parent().unwrap_or(dir.path()))?;
            std::fs::write(path, "")?;
        }
        let (_, list) = get_json(&app, &token, "/api/workbench/files").await?;
        assert_eq!(
            list["files"],
            json!([
                "nitpick.toml",
                "pkg/lib.npk",
                "pkg/nitpick.toml",
                "src/build/steps.npk",
                "src/main.npk"
            ])
        );
        Ok(())
    }

    /// Another daemon can take over the address of one that has stopped. A page
    /// that has files of the first project must not write them into the second.
    #[tokio::test]
    async fn a_page_of_another_project_is_refused() -> Result<(), Box<dyn std::error::Error>> {
        let (first, _first_dist, first_app, first_token) = served_workbench()?;
        let (second, _second_dist, app, token) = served_workbench()?;
        let (_, list) = get_json(&first_app, &first_token, "/api/workbench/files").await?;
        let page_of = list["workspace"].as_str().ok_or("no name")?.to_owned();
        let (_, list) = get_json(&app, &token, "/api/workbench/files").await?;
        let own = list["workspace"].as_str().ok_or("no name")?.to_owned();
        assert_ne!(page_of, own);

        let save = |app: axum::Router, token: String, page_of: Option<String>| async move {
            let mut request = Request::builder()
                .method("POST")
                .uri("/api/workbench/file")
                .header("content-type", "application/json")
                .header(UI_TOKEN_HEADER, token);
            if let Some(page_of) = page_of {
                request = request.header(transport::WORKSPACE_HEADER, page_of);
            }
            let body = json!({
                "relPath": "a.npk", "content": "mod:a;\n", "saveToDisk": true,
                "expectedBaseSha256": "",
            });
            let res = app
                .oneshot(request.body(Body::from(body.to_string()))?)
                .await?;
            let status = res.status();
            let bytes = axum::body::to_bytes(res.into_body(), usize::MAX).await?;
            let answer: Value = serde_json::from_slice(&bytes)?;
            Ok::<_, Box<dyn std::error::Error>>((status, answer))
        };
        let (status, answer) = save(app.clone(), token.clone(), Some(page_of.clone())).await?;
        assert_eq!(status, StatusCode::PRECONDITION_FAILED, "{answer}");
        assert_eq!(
            answer["workspaceRoot"],
            second.path().canonicalize()?.display().to_string()
        );
        assert!(!second.path().join("a.npk").exists());
        // Without a right token it is not said what is served here.
        let (status, answer) =
            save(app.clone(), first_token.clone(), Some(page_of.clone())).await?;
        assert_eq!(status, StatusCode::UNAUTHORIZED);
        assert!(answer.get("workspaceRoot").is_none(), "{answer}");

        for (app, token, page_of) in [
            (app.clone(), token.clone(), Some(own)),
            (first_app, first_token, Some(page_of)),
        ] {
            let (status, answer) = save(app, token, page_of).await?;
            assert_eq!(status, StatusCode::OK, "{answer}");
        }
        assert!(first.path().join("a.npk").exists() && second.path().join("a.npk").exists());
        Ok(())
    }

    /// The workbench learns that another program wrote, or deleted, a file it
    /// shows, and a refused save says what is there now.
    #[tokio::test]
    async fn a_file_changed_by_another_program_is_noticed() -> Result<(), Box<dyn std::error::Error>>
    {
        let (dir, _dist, app, token) = served_workbench()?;
        let path = dir.path().join("a.npk");
        std::fs::write(&path, "mod:a;\n")?;
        let watch = json!({"watch": ["a.npk", "gone.npk", "../out.npk"]}).to_string();
        let on_disk = || async {
            let (_, seen) = post_json(&app, &token, "/api/workbench/files", watch.clone()).await?;
            assert_eq!(seen["files"][0], "a.npk", "{seen}");
            Ok::<_, Box<dyn std::error::Error>>(seen["onDisk"].clone())
        };
        let hash = |text: &str| nitpick_wb_ipc::sha256_hex(text);
        assert_eq!(
            on_disk().await?,
            json!({"a.npk": hash("mod:a;\n"), "gone.npk": null})
        );
        std::fs::write(&path, "mod:a;\n// by another program\n")?;
        let now = hash("mod:a;\n// by another program\n");
        assert_eq!(on_disk().await?["a.npk"], *now);

        let save = |expected: &str| {
            json!({"relPath": "a.npk", "content": "mine", "saveToDisk": true,
                   "expectedBaseSha256": expected})
            .to_string()
        };
        let stale = save(&hash("mod:a;\n"));
        let (status, refused) =
            post_json(&app, &token, "/api/workbench/file", stale.clone()).await?;
        assert_eq!(status, StatusCode::CONFLICT);
        assert_eq!(refused["onDisk"], *now);
        std::fs::remove_file(&path)?;
        let (status, refused) = post_json(&app, &token, "/api/workbench/file", stale).await?;
        assert_eq!(
            (status, &refused["onDisk"]),
            (StatusCode::CONFLICT, &json!(""))
        );
        let (status, _) = post_json(&app, &token, "/api/workbench/file", save("")).await?;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(on_disk().await?["a.npk"], *hash("mine"));
        Ok(())
    }

    /// A file that is called gone becomes a draft in the page, so one that
    /// only cannot be looked at must not be.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_file_out_of_reach_is_not_called_gone() -> Result<(), Box<dyn std::error::Error>> {
        use std::os::unix::fs::PermissionsExt;
        let (dir, _dist, app, token) = served_workbench()?;
        let shut = dir.path().join("shut");
        std::fs::create_dir(&shut)?;
        std::fs::write(shut.join("b.npk"), "mod:b;\n")?;
        std::fs::write(dir.path().join("a.npk"), "mod:a;\n")?;
        let watch = json!({"watch": ["shut/b.npk", "a.npk/was_a_folder.npk"]}).to_string();
        let mode = |bits| std::fs::set_permissions(&shut, PermissionsExt::from_mode(bits));
        mode(0o000)?;
        let seen = post_json(&app, &token, "/api/workbench/files", watch).await;
        mode(0o755)?;
        let on_disk = seen?.1["onDisk"].clone();
        // Someone who may read everything gets its hash.
        assert_ne!(on_disk.get("shut/b.npk"), Some(&Value::Null), "{on_disk}");
        let gone = on_disk.get("a.npk/was_a_folder.npk");
        assert_eq!(gone, Some(&Value::Null), "{on_disk}");
        Ok(())
    }

    /// The page asks for the chat again and again. What it has already is not
    /// sent twice, and nothing new is held back.
    #[tokio::test]
    async fn an_unchanged_chat_is_not_sent_again() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        std::fs::write(dir.path().join("a.npk"), "mod:a;\n")?;
        let read = |thread: &'static str, revision: Value| {
            let (app, token) = (app.clone(), token.clone());
            async move {
                let revision = revision.as_str().unwrap_or_default();
                let query = format!("threadId={thread}&revision={revision}");
                let chat = get_json(&app, &token, &format!("/api/workbench/chat?{query}")).await?;
                Ok::<_, Box<dyn std::error::Error>>(chat.1)
            }
        };
        let empty = read("default", Value::Null).await?;
        assert_eq!(empty["messages"], json!([]));
        let same = read("default", empty["revision"].clone()).await?;
        assert_eq!(
            same,
            json!({"threadId": "default", "revision": empty["revision"], "unchanged": true})
        );

        // A message in any thread, for the list of threads can be new.
        let body = json!({"threadId": "other", "markdown": "Hello"}).to_string();
        post_json(&app, &token, "/api/workbench/chat", body).await?;
        let more = read("default", empty["revision"].clone()).await?;
        assert_eq!(more["threads"], json!(["default", "other"]));
        assert_ne!(more["revision"], empty["revision"]);
        let other = read("other", Value::Null).await?;
        assert_eq!(other["messages"][0]["markdown"], "Hello");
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

    #[tokio::test]
    async fn explorer_lists_all_project_files_and_dirs_and_rejects_binary_reads(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        std::fs::create_dir_all(dir.path().join("src/empty"))?;
        std::fs::write(dir.path().join("src/main.npk"), "mod:main;\n")?;
        std::fs::write(dir.path().join("Makefile"), "all:\n\techo hi\n")?;
        std::fs::write(dir.path().join("blob.bin"), [0xff_u8, 0x00, 0xfe])?;

        let (st, list) = get_json(&app, &token, "/api/workbench/files").await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            list["files"],
            json!(["Makefile", "blob.bin", "src/main.npk"])
        );
        assert_eq!(list["dirs"], json!(["src", "src/empty"]));

        // Text files outside .npk/.toml/.md open cleanly.
        let (st, text) = get_json(&app, &token, "/api/workbench/file?relPath=Makefile").await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(text["content"], "all:\n\techo hi\n");

        // Binary files and folders return clean 400 errors.
        let (st, bin_err) = get_json(&app, &token, "/api/workbench/file?relPath=blob.bin").await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(
            bin_err["error"]
                .as_str()
                .is_some_and(|s| s.contains("binary")),
            "{bin_err}"
        );
        let (st, dir_err) = get_json(&app, &token, "/api/workbench/file?relPath=src").await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        assert!(
            dir_err["error"]
                .as_str()
                .is_some_and(|s| s.contains("folder")),
            "{dir_err}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn moving_a_folder_never_replaces_a_stored_draft(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        std::fs::create_dir(dir.path().join("src"))?;
        std::fs::write(dir.path().join("src/a.npk"), "mod:a;\n")?;
        let uri = "/api/workbench/drafts";
        for (path, text) in [("src/a.npk", "mine"), ("lib/a.npk", "theirs")] {
            let body = json!({"relPath":path, "content":text, "baseSha256":"", "known":""});
            assert_eq!(
                post_json(&app, &token, uri, body.to_string()).await?.0,
                StatusCode::OK
            );
        }
        let rename = || {
            post_json(
                &app,
                &token,
                "/api/workbench/fs/rename",
                json!({"fromRelPath":"src", "toRelPath":"lib"}).to_string(),
            )
        };
        let (status, answer) = rename().await?;
        assert_eq!(status, StatusCode::CONFLICT, "{answer}");
        assert!(answer["error"]
            .as_str()
            .is_some_and(|s| s.contains("lib/a.npk")));
        assert!(dir.path().join("src/a.npk").is_file());
        assert!(!dir.path().join("lib").exists());
        let stored = get_json(&app, &token, uri).await?.1;
        assert_eq!(stored["drafts"].as_array().map(Vec::len), Some(2));
        let known = nitpick_wb_ipc::sha256_hex("theirs");
        delete(
            &app,
            &token,
            &format!("{uri}?relPath=lib/a.npk&sha256={known}"),
        )
        .await?;
        assert_eq!(rename().await?.0, StatusCode::OK);
        let stored = get_json(&app, &token, uri).await?.1;
        assert_eq!(stored["drafts"][0]["relPath"], "lib/a.npk");
        assert_eq!(stored["drafts"][0]["content"], "mine");
        Ok(())
    }

    #[tokio::test]
    async fn deleting_a_file_removes_only_the_draft_the_window_knew(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        let uri = "/api/workbench/drafts";
        let body = json!({"relPath":"a.npk", "content":"mine", "baseSha256":"", "known":""});
        let (status, kept) = post_json(&app, &token, uri, body.to_string()).await?;
        assert_eq!(status, StatusCode::OK);
        for (hash, remaining) in [(json!("stale"), 1), (kept["sha256"].clone(), 0)] {
            std::fs::write(dir.path().join("a.npk"), "mod:a;\n")?;
            let body = json!({"relPath":"a.npk", "knownDrafts":{"a.npk":hash}});
            let (status, _) =
                post_json(&app, &token, "/api/workbench/fs/delete", body.to_string()).await?;
            assert_eq!(status, StatusCode::OK);
            let stored = get_json(&app, &token, uri).await?.1;
            assert_eq!(stored["drafts"].as_array().map(Vec::len), Some(remaining));
        }
        Ok(())
    }

    #[tokio::test]
    async fn fs_routes_create_rename_update_npk_refs_and_delete_safely(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        std::fs::create_dir_all(dir.path().join("src"))?;
        std::fs::write(
            dir.path().join("src/helper.npk"),
            "mod:helper;\npub func:one = int32() never fails { pass 1i32; };\n",
        )?;
        std::fs::write(
            dir.path().join("src/util.npk"),
            "mod:util;\nuse \"./helper.npk\".*;\npub func:two = int32() never fails { pass raw one() + 1i32; };\n",
        )?;
        std::fs::write(
            dir.path().join("src/main.npk"),
            "mod:main;\nuse \"./util.npk\".{two};\nfunc:main = int32() { exit raw two(); };\n",
        )?;
        std::fs::write(
            dir.path().join("src/draft_user.npk"),
            "mod:draft_user;\nuse \"./util.npk\".*;\n",
        )?;

        // Unauthenticated requests (or wrong token) are refused on all /fs/* routes.
        for route in [
            "/api/workbench/fs/mkdir",
            "/api/workbench/fs/rename",
            "/api/workbench/fs/delete",
        ] {
            let (st, _) = post_json(&app, "wrong-token", route, "{}".into()).await?;
            assert_eq!(st, StatusCode::UNAUTHORIZED, "{route}");
        }

        // Create folder, refuse duplicate and unsafe paths.
        let (st, body) = post_json(
            &app,
            &token,
            "/api/workbench/fs/mkdir",
            json!({"relPath": "src/core"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert!(dir.path().join("src/core").is_dir());

        let (st, _) = post_json(
            &app,
            &token,
            "/api/workbench/fs/mkdir",
            json!({"relPath": "src/core"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::CONFLICT);

        for bad in ["../escape", ".git/hooks", ".nitpick/bad"] {
            let (st, _) = post_json(
                &app,
                &token,
                "/api/workbench/fs/mkdir",
                json!({"relPath": bad}).to_string(),
            )
            .await?;
            assert_eq!(st, StatusCode::BAD_REQUEST, "{bad}");
        }

        // Move and rename src/util.npk -> src/core/calc.npk while src/draft_user.npk
        // has unsaved changes: clean files update on disk, dirty buffer gets draftEdits.
        let draft_text = "mod:draft_user;\n// unsaved\nuse \"./util.npk\".*;\n";
        let (st, moved) = post_json(
            &app,
            &token,
            "/api/workbench/fs/rename",
            json!({
                "fromRelPath": "src/util.npk",
                "toRelPath": "src/core/calc.npk",
                "updateRefs": true,
                "moduleDrafts": { "src/draft_user.npk": draft_text }
            })
            .to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{moved}");
        assert!(!dir.path().join("src/util.npk").exists());
        assert_eq!(
            std::fs::read_to_string(dir.path().join("src/core/calc.npk"))?,
            "mod:calc;\nuse \"../helper.npk\".*;\npub func:two = int32() never fails { pass raw one() + 1i32; };\n"
        );
        assert_eq!(
            std::fs::read_to_string(dir.path().join("src/main.npk"))?,
            "mod:main;\nuse \"./core/calc.npk\".{two};\nfunc:main = int32() { exit raw two(); };\n"
        );
        // Dirty buffer on disk was NOT overwritten; instead draftEdits returned.
        assert!(
            std::fs::read_to_string(dir.path().join("src/draft_user.npk"))?
                .contains("\"./util.npk\""),
            "dirty file on disk must not be overwritten"
        );
        assert_eq!(
            moved["draftEdits"]["src/draft_user.npk"],
            json!([{
                "range": { "startLine": 3, "startCol": 5, "endLine": 3, "endCol": 17 },
                "newText": "\"./core/calc.npk\""
            }])
        );

        // Moving a folder into itself is refused; moving to a new path updates imports.
        let (st, _) = post_json(
            &app,
            &token,
            "/api/workbench/fs/rename",
            json!({"fromRelPath": "src/core", "toRelPath": "src/core/nested"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);

        let (st, folder_move) = post_json(
            &app,
            &token,
            "/api/workbench/fs/rename",
            json!({"fromRelPath": "src/core", "toRelPath": "src/math"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{folder_move}");
        assert!(dir.path().join("src/math/calc.npk").is_file());
        assert!(std::fs::read_to_string(dir.path().join("src/main.npk"))?
            .contains("use \"./math/calc.npk\".{two};"));

        // Deleting a non-empty folder requires recursive = true.
        let (st, _) = post_json(
            &app,
            &token,
            "/api/workbench/fs/delete",
            json!({"relPath": "src/math", "recursive": false}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::CONFLICT);
        assert!(dir.path().join("src/math/calc.npk").exists());

        let (st, del) = post_json(
            &app,
            &token,
            "/api/workbench/fs/delete",
            json!({"relPath": "src/math", "recursive": true}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{del}");
        assert!(!dir.path().join("src/math").exists());
        assert_eq!(del["files"], json!(["src/math/calc.npk"]));
        Ok(())
    }

    /// The program begins in a file that `nitpick.toml` names, and its other
    /// lines stay as they are written.
    #[tokio::test]
    async fn the_entry_of_a_project_follows_its_file() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _dist, app, token) = served_workbench()?;
        let root = dir.path();
        let toml = |entry: &str| {
            format!("# mine\n[project]\nname   = 'x'\n\n[build]  # how\nentry={entry} # first\n")
        };
        let ask = |from: &str, to: &str, more: Value| {
            let mut body = json!({"fromRelPath": from, "toRelPath": to});
            if let (Some(body), Some(more)) = (body.as_object_mut(), more.as_object()) {
                body.extend(more.clone());
            }
            let (app, token) = (app.clone(), token.clone());
            async move { post_json(&app, &token, "/api/workbench/fs/rename", body.to_string()).await }
        };
        let read = |rel: &str| std::fs::read_to_string(root.join(rel));
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::create_dir_all(root.join("sub/src"))?;
        std::fs::write(root.join("nitpick.toml"), toml("'src/main.npk'"))?;
        std::fs::write(root.join("src/main.npk"), "mod:main;\n")?;
        std::fs::write(root.join("sub/nitpick.toml"), toml("\"./src/main.npk\""))?;
        std::fs::write(root.join("sub/src/main.npk"), "mod:main;\n")?;

        // The file itself, then a folder that holds it.
        let (_, moved) = ask("src/main.npk", "src/app.npk", json!({})).await?;
        assert_eq!(
            moved["updatedFiles"],
            json!(["nitpick.toml", "src/app.npk"])
        );
        assert_eq!(read("nitpick.toml")?, toml("'src/app.npk'"));
        ask("src", "code/it's", json!({})).await?;
        assert_eq!(read("nitpick.toml")?, toml("\"code/it's/app.npk\""));
        // Each project has its own entry, from its own folder.
        assert_eq!(read("sub/nitpick.toml")?, toml("\"./src/main.npk\""));
        ask("sub/src", "sub/lib", json!({})).await?;
        assert_eq!(read("sub/nitpick.toml")?, toml("\"./lib/main.npk\""));
        ask("sub", "part", json!({})).await?;
        assert_eq!(read("part/nitpick.toml")?, toml("\"./lib/main.npk\""));

        // Unsaved text is changed in the page, at its own place.
        let draft = format!("# more\n{}", toml("\"code/it's/app.npk\""));
        let drafts = json!({"manifestDrafts": {"nitpick.toml": draft}});
        let (_, moved) = ask("code/it's/app.npk", "code/app.npk", drafts).await?;
        assert_eq!(
            moved["draftEdits"]["nitpick.toml"],
            json!([{
                "range": {"startLine": 7, "startCol": 7, "endLine": 7, "endCol": 26},
                "newText": "\"code/app.npk\""
            }])
        );
        assert_eq!(read("nitpick.toml")?, toml("\"code/it's/app.npk\""));
        // Left as it is when the person wants it so, and named when the file
        // is outside the project from then on.
        std::fs::write(root.join("nitpick.toml"), toml("'code/app.npk'"))?;
        ask("code/app.npk", "code/b.npk", json!({"updateRefs": false})).await?;
        assert_eq!(read("nitpick.toml")?, toml("'code/app.npk'"));
        let (_, moved) = ask("part/lib/main.npk", "code/main.npk", json!({})).await?;
        assert_eq!(moved["notUpdated"], json!(["part/nitpick.toml"]));
        Ok(())
    }

    /// The move is done by then, so the person has to know what still names the
    /// old path.
    #[cfg(unix)]
    #[tokio::test]
    async fn a_move_names_the_files_it_could_not_change() -> Result<(), Box<dyn std::error::Error>>
    {
        let (dir, _dist, app, token) = served_workbench()?;
        let root = dir.path();
        let locked = root.join("locked");
        std::fs::create_dir(root.join("src"))?;
        std::fs::create_dir(&locked)?;
        std::fs::write(root.join("src/util.npk"), "mod:util;\n")?;
        let user = "mod:user;\nuse \"../src/util.npk\".*;\n";
        std::fs::write(locked.join("user.npk"), user)?;
        let allow = |mode| {
            use std::os::unix::fs::PermissionsExt;
            std::fs::set_permissions(&locked, std::fs::Permissions::from_mode(mode))
        };
        allow(0o555)?;
        // Nothing is locked for root.
        if std::fs::write(locked.join("probe"), "").is_ok() {
            return Ok(());
        }
        let body = json!({"fromRelPath": "src/util.npk", "toRelPath": "src/tool.npk"});
        let uri = "/api/workbench/fs/rename";
        let answer = post_json(&app, &token, uri, body.to_string()).await;
        allow(0o755)?;
        let (st, moved) = answer?;
        assert_eq!(st, StatusCode::OK, "{moved}");
        assert_eq!(moved["updatedFiles"], json!(["src/tool.npk"]));
        assert_eq!(moved["notUpdated"], json!(["locked/user.npk"]));
        Ok(())
    }

    #[tokio::test]
    async fn terminal_routes_enforce_workbench_auth_tickets_and_origin(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _ui, app, token) = served_workbench()?;

        // MCP bearer / missing workbench token cannot create or list terminals.
        let (st, _) = post_json(
            &app,
            "wrong-token",
            "/api/workbench/terminal/sessions",
            "{}".to_owned(),
        )
        .await?;
        assert_eq!(st, StatusCode::UNAUTHORIZED);
        let unauth_list = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/workbench/terminal/sessions")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(unauth_list.status(), StatusCode::UNAUTHORIZED);

        // Create a real PTY session with valid workbench token.
        let (st, created) = post_json(
            &app,
            &token,
            "/api/workbench/terminal/sessions",
            json!({"cols": 90, "rows": 28}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{created}");
        let session_id = created["sessionId"].as_str().unwrap_or("");
        let ticket = created["ticket"].as_str().unwrap_or("");
        assert!(!session_id.is_empty());
        assert!(!ticket.is_empty());
        assert_eq!(
            created["cwd"].as_str(),
            Some(dir.path().to_string_lossy().as_ref())
        );
        assert_eq!(created["cols"], 90);
        assert_eq!(created["rows"], 28);

        // WebSocket endpoint refuses missing/wrong ticket and cross-site Origin.
        let missing_ticket = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!("/api/workbench/terminal/ws/{session_id}"))
                    .header("host", "127.0.0.1:4317")
                    .header("connection", "upgrade")
                    .header("upgrade", "websocket")
                    .header("sec-websocket-version", "13")
                    .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(missing_ticket.status(), StatusCode::UNAUTHORIZED);

        let evil_origin = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri(format!(
                        "/api/workbench/terminal/ws/{session_id}?ticket={ticket}"
                    ))
                    .header("host", "127.0.0.1:4317")
                    .header("origin", "https://evil.example")
                    .header("connection", "upgrade")
                    .header("upgrade", "websocket")
                    .header("sec-websocket-version", "13")
                    .header("sec-websocket-key", "dGhlIHNhbXBsZSBub25jZQ==")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(evil_origin.status(), StatusCode::FORBIDDEN);

        // List sessions shows our active session.
        let list_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/workbench/terminal/sessions")
                    .header(UI_TOKEN_HEADER, &token)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(list_res.status(), StatusCode::OK);
        let list_body: Value = serde_json::from_slice(
            &axum::body::to_bytes(list_res.into_body(), 1024 * 1024).await?,
        )?;
        assert_eq!(list_body["sessions"].as_array().map(Vec::len), Some(1));
        assert_eq!(list_body["sessions"][0]["sessionId"], session_id);

        // Attach issues a fresh ticket.
        let (st, attached) = post_json(
            &app,
            &token,
            &format!("/api/workbench/terminal/sessions/{session_id}/attach"),
            "{}".to_owned(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{attached}");
        let ticket2 = attached["ticket"].as_str().unwrap_or("");
        assert!(!ticket2.is_empty());
        assert_ne!(ticket2, ticket);

        // Deleting terminates and removes the session.
        let del_res = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("DELETE")
                    .uri(format!("/api/workbench/terminal/sessions/{session_id}"))
                    .header(UI_TOKEN_HEADER, &token)
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(del_res.status(), StatusCode::NO_CONTENT);

        // Subsequent attach returns 404.
        let (st, _) = post_json(
            &app,
            &token,
            &format!("/api/workbench/terminal/sessions/{session_id}/attach"),
            "{}".to_owned(),
        )
        .await?;
        assert_eq!(st, StatusCode::NOT_FOUND);
        Ok(())
    }

    #[tokio::test]
    async fn git_routes_cover_status_diff_stage_commit_branch_pull_push_and_auth(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _ui, app, token) = served_workbench()?;
        let root = dir.path();
        let git =
            |cwd: &std::path::Path, args: &[&str]| -> Result<(), Box<dyn std::error::Error>> {
                let out = std::process::Command::new("git")
                    .args(args)
                    .current_dir(cwd)
                    .env("GIT_AUTHOR_NAME", "Test User")
                    .env("GIT_AUTHOR_EMAIL", "test@example.invalid")
                    .env("GIT_COMMITTER_NAME", "Test User")
                    .env("GIT_COMMITTER_EMAIL", "test@example.invalid")
                    .output()?;
                assert!(
                    out.status.success(),
                    "git {:?} failed: {}",
                    args,
                    String::from_utf8_lossy(&out.stderr)
                );
                Ok(())
            };

        // Missing workbench token is refused.
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .uri("/api/workbench/git/status")
                    .body(Body::empty())?,
            )
            .await?;
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Non-repo returns available: true, isRepo: false cleanly (200).
        let get_json = |uri: String| {
            let app = app.clone();
            let token = token.clone();
            async move {
                let res = app
                    .oneshot(
                        Request::builder()
                            .uri(uri)
                            .header(UI_TOKEN_HEADER, &token)
                            .body(Body::empty())?,
                    )
                    .await?;
                let st = res.status();
                let bytes = axum::body::to_bytes(res.into_body(), 4 * 1024 * 1024).await?;
                let body: Value = serde_json::from_slice(&bytes)?;
                Ok::<_, Box<dyn std::error::Error>>((st, body))
            }
        };
        let (st, non_repo) = get_json("/api/workbench/git/status".to_owned()).await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(non_repo["available"], true);
        assert_eq!(non_repo["isRepo"], false);

        // Initialize repo + local bare remote so pull and push work offline.
        let remote_dir = tempfile::tempdir()?;
        git(remote_dir.path(), &["init", "--bare", "-b", "main"])?;
        git(root, &["init", "-b", "main"])?;
        git(root, &["config", "user.name", "Test User"])?;
        git(root, &["config", "user.email", "test@example.invalid"])?;
        git(root, &["config", "commit.gpgsign", "false"])?;
        git(
            root,
            &[
                "remote",
                "add",
                "origin",
                &remote_dir.path().to_string_lossy(),
            ],
        )?;
        std::fs::write(root.join("hello.npk"), "mod:hello;\n")?;
        std::fs::write(root.join("blob.bin"), [0u8, 0xff, 0xfe, 1u8])?;

        // Unborn HEAD status lists untracked files and initial branch.
        let (st, unborn) = get_json("/api/workbench/git/status".to_owned()).await?;
        assert_eq!(st, StatusCode::OK, "{unborn}");
        assert_eq!(unborn["isRepo"], true);
        assert_eq!(unborn["branch"], "main");
        assert_eq!(unborn["unborn"], true);
        assert_eq!(unborn["untracked"].as_array().map(Vec::len), Some(2));

        // Stage + unstage on unborn HEAD works via git rm --cached.
        let (st, staged_unborn) = post_json(
            &app,
            &token,
            "/api/workbench/git/stage",
            json!({"relPaths": ["hello.npk"]}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{staged_unborn}");
        assert_eq!(staged_unborn["status"]["staged"][0]["relPath"], "hello.npk");
        let (st, unstaged_unborn) = post_json(
            &app,
            &token,
            "/api/workbench/git/unstage",
            json!({"relPaths": ["hello.npk"]}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{unstaged_unborn}");
        assert_eq!(
            unstaged_unborn["status"]["staged"].as_array().map(Vec::len),
            Some(0)
        );

        // Binary diff flags binary: true cleanly.
        let (st, bin_diff) =
            get_json("/api/workbench/git/diff?relPath=blob.bin&staged=false".to_owned()).await?;
        assert_eq!(st, StatusCode::OK, "{bin_diff}");
        assert_eq!(bin_diff["binary"], true);

        // Stage hello.npk and commit initial snapshot.
        let (st, _) = post_json(
            &app,
            &token,
            "/api/workbench/git/stage",
            json!({"relPaths": ["hello.npk"]}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, committed) = post_json(
            &app,
            &token,
            "/api/workbench/git/commit",
            json!({"message": "Initial commit"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{committed}");
        assert_eq!(committed["status"]["unborn"], false);
        assert_eq!(
            committed["status"]["recentCommits"][0]["subject"],
            "Initial commit"
        );

        // Modify hello.npk -> check working diff, stage, check staged diff, push to bare remote.
        std::fs::write(root.join("hello.npk"), "mod:hello;\n// v2\n")?;
        let (st, wt_diff) =
            get_json("/api/workbench/git/diff?relPath=hello.npk&staged=false".to_owned()).await?;
        assert_eq!(st, StatusCode::OK, "{wt_diff}");
        assert_eq!(wt_diff["original"], "mod:hello;\n");
        assert_eq!(wt_diff["modified"], "mod:hello;\n// v2\n");

        let (st, _) = post_json(
            &app,
            &token,
            "/api/workbench/git/stage",
            json!({"relPaths": ["hello.npk"]}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);
        let (st, idx_diff) =
            get_json("/api/workbench/git/diff?relPath=hello.npk&staged=true".to_owned()).await?;
        assert_eq!(st, StatusCode::OK, "{idx_diff}");
        assert_eq!(idx_diff["original"], "mod:hello;\n");
        assert_eq!(idx_diff["modified"], "mod:hello;\n// v2\n");

        let (st, _) = post_json(
            &app,
            &token,
            "/api/workbench/git/commit",
            json!({"message": "Add v2 comment"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK);

        // Push sets upstream and publishes to local bare remote.
        let (st, pushed) =
            post_json(&app, &token, "/api/workbench/git/push", "{}".to_owned()).await?;
        assert_eq!(st, StatusCode::OK, "{pushed}");
        assert_eq!(pushed["status"]["upstream"], "origin/main");

        // Switch to a new branch, then back to main.
        let (st, created_br) = post_json(
            &app,
            &token,
            "/api/workbench/git/branch/switch",
            json!({"branch": "feature/demo", "create": true}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{created_br}");
        assert_eq!(created_br["status"]["branch"], "feature/demo");

        let (st, back) = post_json(
            &app,
            &token,
            "/api/workbench/git/branch/switch",
            json!({"branch": "main", "create": false}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{back}");
        assert_eq!(back["status"]["branch"], "main");

        // Another clone pushes a commit to remote -> pull brings it into workspace.
        let peer = tempfile::tempdir()?;
        git(
            peer.path(),
            &["clone", &remote_dir.path().to_string_lossy(), "."],
        )?;
        git(peer.path(), &["config", "user.name", "Peer"])?;
        git(
            peer.path(),
            &["config", "user.email", "peer@example.invalid"],
        )?;
        git(peer.path(), &["config", "commit.gpgsign", "false"])?;
        std::fs::write(peer.path().join("from_remote.txt"), "remote line\n")?;
        git(peer.path(), &["add", "from_remote.txt"])?;
        git(peer.path(), &["commit", "-m", "Remote commit"])?;
        git(peer.path(), &["push", "origin", "main"])?;

        let (st, pulled) =
            post_json(&app, &token, "/api/workbench/git/pull", "{}".to_owned()).await?;
        assert_eq!(st, StatusCode::OK, "{pulled}");
        assert_eq!(
            std::fs::read_to_string(root.join("from_remote.txt"))?,
            "remote line\n"
        );

        // Discard unstaged edit reverts working tree file cleanly.
        std::fs::write(root.join("hello.npk"), "mod:hello;\n// throwaway\n")?;
        let (st, discarded) = post_json(
            &app,
            &token,
            "/api/workbench/git/discard",
            json!({"relPath": "hello.npk", "untracked": false}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{discarded}");
        assert_eq!(
            std::fs::read_to_string(root.join("hello.npk"))?,
            "mod:hello;\n// v2\n"
        );

        // Invalid branch name and unsafe path are rejected.
        let (st, _) = post_json(
            &app,
            &token,
            "/api/workbench/git/branch/switch",
            json!({"branch": "--evil", "create": true}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        let (st, _) = post_json(
            &app,
            &token,
            "/api/workbench/git/stage",
            json!({"relPaths": ["../outside.txt"]}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::BAD_REQUEST);
        Ok(())
    }

    /// Runs Git as a person would beside Anvil, and returns what it prints.
    fn git(cwd: &std::path::Path, args: &[&str]) -> Result<String, Box<dyn std::error::Error>> {
        let out = std::process::Command::new("git")
            .args([
                "-c",
                "user.name=Test",
                "-c",
                "user.email=test@example.invalid",
            ])
            .args(["-c", "commit.gpgsign=false"])
            .args(args)
            .current_dir(cwd)
            .output()?;
        if !out.status.success() {
            return Err(format!("git {args:?}: {}", String::from_utf8_lossy(&out.stderr)).into());
        }
        Ok(String::from_utf8(out.stdout)?)
    }

    fn new_repository(root: &std::path::Path) -> Result<(), Box<dyn std::error::Error>> {
        git(root, &["init", "-b", "main"])?;
        git(root, &["config", "user.name", "Test"])?;
        git(root, &["config", "user.email", "test@example.invalid"])?;
        git(root, &["config", "commit.gpgsign", "false"])?;
        git(root, &["config", "pull.rebase", "false"])?;
        Ok(())
    }

    /// The paths in one list of a Git status, each with its letter.
    fn changes(status: &Value, list: &str) -> Vec<String> {
        let entries = status[list].as_array().into_iter().flatten();
        entries
            .map(|e| {
                let field = |name: &str| e[name].as_str().unwrap_or_default().to_owned();
                field("status") + " " + &field("relPath")
            })
            .collect()
    }

    /// Git reads a path as a pattern unless it is told not to, and discarding
    /// `data[1].txt` then took the changes of `data1.txt` with it.
    #[tokio::test]
    async fn git_takes_a_path_for_that_file_only() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _ui, app, token) = served_workbench()?;
        let root = dir.path();
        let ask = |action: &str, body: Value| {
            let uri = format!("/api/workbench/git/{action}");
            let (app, token) = (app.clone(), token.clone());
            async move { post_json(&app, &token, &uri, body.to_string()).await }
        };
        new_repository(root)?;
        for name in ["data1.txt", "data[1].txt"] {
            std::fs::write(root.join(name), "first\n")?;
        }

        // Before the first commit, also when the file has changed since.
        let both = json!({"relPaths": ["data[1].txt"]});
        let (_, staged) = ask("stage", both.clone()).await?;
        assert_eq!(changes(&staged["status"], "staged"), ["A data[1].txt"]);
        std::fs::write(root.join("data[1].txt"), "second\n")?;
        let (st, unstaged) = ask("unstage", both.clone()).await?;
        assert_eq!(st, StatusCode::OK, "{unstaged}");
        assert_eq!(changes(&unstaged["status"], "staged"), [""; 0]);
        assert_eq!(
            std::fs::read_to_string(root.join("data[1].txt"))?,
            "second\n"
        );

        git(root, &["add", "data1.txt", "data[1].txt"])?;
        git(root, &["commit", "-m", "first"])?;
        for name in ["data1.txt", "data[1].txt"] {
            std::fs::write(root.join(name), "changed\n")?;
        }
        git(root, &["add", "data1.txt", "data[1].txt"])?;
        let (_, unstaged) = ask("unstage", both.clone()).await?;
        assert_eq!(changes(&unstaged["status"], "staged"), ["M data1.txt"]);
        git(root, &["reset"])?;
        let (_, staged) = ask("stage", both).await?;
        assert_eq!(changes(&staged["status"], "staged"), ["M data[1].txt"]);
        git(root, &["reset"])?;
        let (st, _) = ask("discard", json!({"relPath": "data[1].txt"})).await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(
            std::fs::read_to_string(root.join("data1.txt"))?,
            "changed\n",
            "another file lost its changes"
        );
        assert_eq!(
            std::fs::read_to_string(root.join("data[1].txt"))?,
            "second\n"
        );
        Ok(())
    }

    /// A folder inside a repository is served: what is staged elsewhere in the
    /// repository is not shown among the changes, and a commit takes it too.
    #[tokio::test]
    async fn a_commit_says_what_it_takes_from_outside_the_folder(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        let served = root.join("app");
        std::fs::create_dir(&served)?;
        new_repository(root)?;
        std::fs::write(served.join("old.txt"), "1\n2\n3\n4\n5\n")?;
        std::fs::write(root.join("other.txt"), "other\n")?;
        git(root, &["add", "-A"])?;
        git(root, &["commit", "-m", "first"])?;
        let (_ui, app, token) = served_folder(&served)?;
        let ask = |action: &str, body: Value| {
            let uri = format!("/api/workbench/git/{action}");
            let (app, token) = (app.clone(), token.clone());
            async move { post_json(&app, &token, &uri, body.to_string()).await }
        };

        std::fs::write(root.join("other.txt"), "half done\n")?;
        git(root, &["add", "other.txt"])?;
        git(&served, &["mv", "old.txt", "new.txt"])?;
        let status = get_json(&app, &token, "/api/workbench/git/status").await?.1;
        assert_eq!(changes(&status, "staged"), ["R new.txt"]);
        assert_eq!(status["stagedOutside"], json!(["other.txt"]));
        let head = git(root, &["rev-parse", "HEAD"])?;
        let (st, refused) = ask("commit", json!({"message": "rename"})).await?;
        assert_eq!(st, StatusCode::CONFLICT, "{refused}");
        assert!(refused["error"]
            .as_str()
            .is_some_and(|e| e.contains("other.txt")));
        assert_eq!(git(root, &["rev-parse", "HEAD"])?, head);

        // A renamed file is compared with what it was, and unstaged whole.
        let uri = "/api/workbench/git/diff?relPath=new.txt&staged=true";
        let diff = get_json(&app, &token, uri).await?.1;
        assert_eq!(diff["original"], "1\n2\n3\n4\n5\n");
        let (_, unstaged) = ask("unstage", json!({"relPaths": ["new.txt"]})).await?;
        let unstaged = &unstaged["status"];
        assert_eq!(changes(unstaged, "staged"), [""; 0]);
        assert_eq!(changes(unstaged, "unstaged"), ["D old.txt"]);

        let both = json!({"message": "both", "withOutside": true});
        ask("stage", json!({"relPaths": ["new.txt"]})).await?;
        let (st, done) = ask("commit", both).await?;
        assert_eq!(st, StatusCode::OK, "{done}");
        assert_eq!(done["status"]["stagedOutside"], json!([]));
        Ok(())
    }

    /// A pull that stops on a conflict names it, and the merge can be finished.
    #[tokio::test]
    async fn a_pull_with_conflicts_can_be_finished() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _ui, app, token) = served_workbench()?;
        let root = dir.path();
        let ask = |action: &str, body: Value| {
            let uri = format!("/api/workbench/git/{action}");
            let (app, token) = (app.clone(), token.clone());
            async move { post_json(&app, &token, &uri, body.to_string()).await }
        };
        let (remote, peer) = (tempfile::tempdir()?, tempfile::tempdir()?);
        let remote_path = remote.path().to_string_lossy().into_owned();
        git(remote.path(), &["init", "--bare", "-b", "main"])?;
        new_repository(root)?;
        let file = root.join("a.txt");
        std::fs::write(&file, "start\n")?;
        git(root, &["add", "a.txt"])?;
        git(root, &["commit", "-m", "start"])?;
        git(root, &["remote", "add", "origin", &remote_path])?;
        git(root, &["push", "-u", "origin", "main"])?;
        git(peer.path(), &["clone", &remote_path, "."])?;
        std::fs::write(peer.path().join("a.txt"), "theirs\n")?;
        git(peer.path(), &["commit", "-am", "theirs"])?;
        git(peer.path(), &["push"])?;
        std::fs::write(&file, "mine\n")?;
        git(root, &["commit", "-am", "mine"])?;

        let (st, stopped) = ask("pull", json!({})).await?;
        assert_eq!(st, StatusCode::CONFLICT, "{stopped}");
        let why = stopped["error"].as_str().unwrap_or_default();
        assert!(why.contains("Merge conflict in a.txt"), "{why}");
        let status = get_json(&app, &token, "/api/workbench/git/status").await?.1;
        assert_eq!(changes(&status, "conflicts"), ["UU a.txt"]);
        assert_eq!(status["merging"], true);
        let uri = "/api/workbench/git/diff?relPath=a.txt";
        let diff = get_json(&app, &token, uri).await?.1;
        assert_eq!(diff["originalLabel"], "This branch");
        assert_eq!(diff["original"], "mine\n");

        // With this branch's text nothing is staged, and a commit is due yet.
        std::fs::write(&file, "mine\n")?;
        let (_, resolved) = ask("stage", json!({"relPaths": ["a.txt"]})).await?;
        assert_eq!(changes(&resolved["status"], "conflicts"), [""; 0]);
        assert_eq!(changes(&resolved["status"], "staged"), [""; 0]);
        assert_eq!(resolved["status"]["merging"], true);
        let (st, done) = ask("commit", json!({"message": "merge"})).await?;
        assert_eq!(st, StatusCode::OK, "{done}");
        assert_eq!(done["status"]["merging"], false);
        Ok(())
    }

    /// The page asks for the status every few seconds, and `git commit` in a
    /// terminal fails while another command holds the index.
    #[tokio::test]
    async fn a_git_status_leaves_the_index_alone() -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _ui, app, token) = served_workbench()?;
        let root = dir.path();
        new_repository(root)?;
        let file = root.join("a.txt");
        std::fs::write(&file, "a\n")?;
        git(root, &["add", "a.txt"])?;
        git(root, &["commit", "-m", "a"])?;
        // Git would now note in the index that the file is still the same.
        let earlier = std::time::SystemTime::now() - std::time::Duration::from_secs(60);
        std::fs::File::options()
            .write(true)
            .open(&file)?
            .set_modified(earlier)?;
        let index = std::fs::read(root.join(".git/index"))?;
        let (st, _) = get_json(&app, &token, "/api/workbench/git/status").await?;
        assert_eq!(st, StatusCode::OK);
        assert_eq!(std::fs::read(root.join(".git/index"))?, index);
        Ok(())
    }

    #[tokio::test]
    async fn workspace_search_finds_saved_and_draft_text_skips_binary_and_checks_auth(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _ui, app, token) = served_workbench()?;
        let root = dir.path();
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::write(
            root.join("src/main.npk"),
            "mod:main;\n// Compute total\nfunc:compute = int32() {\n    pass 42i32;\n}\n",
        )?;
        std::fs::write(root.join("README.md"), "Total recall and compute_all\n")?;
        std::fs::write(root.join("bin.dat"), b"total\0binary")?;

        // Unauthenticated search is rejected.
        let unauth = app
            .clone()
            .oneshot(
                Request::builder()
                    .method("POST")
                    .uri("/api/workbench/search")
                    .header("content-type", "application/json")
                    .body(Body::from(r#"{"query":"total"}"#))?,
            )
            .await?;
        assert_eq!(unauth.status(), StatusCode::UNAUTHORIZED);

        // Case-insensitive search finds disk matches and skips binary file.
        let (st, body) = post_json(
            &app,
            &token,
            "/api/workbench/search",
            json!({"query": "total"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{body}");
        assert_eq!(body["searchedFiles"], 2);
        let matches = body["matches"].as_array().ok_or("missing matches")?;
        assert_eq!(matches.len(), 2);
        assert_eq!(matches[0]["relPath"], "README.md");
        assert_eq!(matches[1]["relPath"], "src/main.npk");
        assert_eq!(matches[1]["line"], 2);

        // Case-sensitive + whole-word filters accurately.
        let (st, ww) = post_json(
            &app,
            &token,
            "/api/workbench/search",
            json!({"query": "compute", "caseSensitive": true, "wholeWord": true}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{ww}");
        let ww_matches = ww["matches"].as_array().ok_or("missing matches")?;
        assert_eq!(ww_matches.len(), 1);
        assert_eq!(ww_matches[0]["relPath"], "src/main.npk");
        assert_eq!(ww_matches[0]["line"], 3);
        assert_eq!(ww_matches[0]["col"], 6);
        assert_eq!(ww_matches[0]["endCol"], 13);

        // Unsaved drafts override disk content and include scratch files.
        let (st, with_drafts) = post_json(
            &app,
            &token,
            "/api/workbench/search",
            json!({
                "query": "scratch_needle",
                "drafts": {
                    "src/main.npk": "mod:main;\n// scratch_needle here\n",
                    "unsaved_new.npk": "mod:unsaved_new;\n// scratch_needle too\n"
                }
            })
            .to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{with_drafts}");
        let draft_matches = with_drafts["matches"].as_array().ok_or("missing matches")?;
        assert_eq!(draft_matches.len(), 2);
        assert_eq!(draft_matches[0]["relPath"], "src/main.npk");
        assert_eq!(draft_matches[1]["relPath"], "unsaved_new.npk");
        Ok(())
    }

    #[tokio::test]
    async fn plan_entries_handles_draft_manifests_backslashes_and_moved_manifests(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let (dir, _ui, app, token) = served_workbench()?;
        let root = dir.path();
        std::fs::create_dir_all(root.join("src"))?;
        std::fs::create_dir_all(root.join("sub/src"))?;
        std::fs::write(root.join("src/main.npk"), "mod:main;\n")?;
        std::fs::write(root.join("sub/src/app.npk"), "mod:app;\n")?;
        std::fs::write(
            root.join("sub/nitpick.toml"),
            "[build]\nentry = '.\\src\\app.npk'\n",
        )?;

        // 1. Never-saved root nitpick.toml draft receives draftEdits when src/main.npk moves.
        let draft_toml = "[build]\nentry = \"src/main.npk\"\n";
        let (st, res) = post_json(
            &app,
            &token,
            "/api/workbench/fs/rename",
            json!({
                "fromRelPath": "src/main.npk",
                "toRelPath": "src/entry.npk",
                "manifestDrafts": { "nitpick.toml": draft_toml }
            })
            .to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{res}");
        assert!(
            res["draftEdits"]["nitpick.toml"].is_array(),
            "never-saved nitpick.toml draft must get draftEdits: {res}"
        );

        // 2. Backslash entry `.\src\app.npk` updates when sub/src/app.npk moves.
        let (st, res) = post_json(
            &app,
            &token,
            "/api/workbench/fs/rename",
            json!({"fromRelPath": "sub/src/app.npk", "toRelPath": "sub/src/run.npk"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{res}");
        let sub_toml = std::fs::read_to_string(root.join("sub/nitpick.toml"))?;
        assert!(
            sub_toml.contains("run.npk"),
            "backslash entry not updated: {sub_toml}"
        );

        // 3. Moving sub/nitpick.toml up to root updates its entry to sub/src/run.npk.
        let (st, res) = post_json(
            &app,
            &token,
            "/api/workbench/fs/rename",
            json!({"fromRelPath": "sub/nitpick.toml", "toRelPath": "nitpick.toml"}).to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{res}");
        let root_toml = std::fs::read_to_string(root.join("nitpick.toml"))?;
        assert!(
            root_toml.contains("sub"),
            "moving manifest to parent folder must update entry: {root_toml}"
        );
        Ok(())
    }

    #[tokio::test]
    async fn list_ws_files_keeps_collecting_dirs_and_other_files_past_primary_cap(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let root = dir.path();
        std::fs::create_dir_all(root.join("a_docs"))?;
        std::fs::create_dir_all(root.join("z_other"))?;
        for i in 0..4_005 {
            std::fs::write(root.join(format!("a_docs/d{i:04}.md")), "")?;
        }
        std::fs::write(root.join("z_other/keep.txt"), "hi")?;
        let (files, dirs, truncated) =
            crate::transport::list_ws_files(root, &root.join(".nitpick/state"));
        assert!(truncated);
        assert!(dirs.contains(&"z_other".to_owned()), "missing dir z_other");
        assert!(
            files.contains(&"z_other/keep.txt".to_owned()),
            "missing other file z_other/keep.txt"
        );
        Ok(())
    }

    #[tokio::test]
    async fn git_commit_checks_exact_confirmed_outside_and_diffs_colon_names(
    ) -> Result<(), Box<dyn std::error::Error>> {
        let dir = tempfile::tempdir()?;
        let repo = dir.path();
        new_repository(repo)?;
        std::fs::create_dir_all(repo.join("sub"))?;
        std::fs::write(repo.join("sub/a.txt"), "v1\n")?;
        std::fs::write(repo.join("sub/2:notes.txt"), "one\n")?;
        git(repo, &["add", "."])?;
        git(repo, &["commit", "-m", "init"])?;

        let (_dist, app, token) = served_folder(&repo.join("sub"))?;

        // Stage a change to `2:notes.txt` and verify diff resolves `:0:` instead of stage 2.
        std::fs::write(repo.join("sub/2:notes.txt"), "two\n")?;
        git(repo, &["add", "sub/2:notes.txt"])?;
        let (st, diff) = get_json(
            &app,
            &token,
            "/api/workbench/git/diff?relPath=2%3Anotes.txt&staged=true",
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{diff}");
        assert_eq!(
            diff["modified"], "two\n",
            "diff misparsed 2:notes.txt: {diff}"
        );

        // Stage two files outside `sub/`; confirming only one must still be rejected.
        std::fs::write(repo.join("out1.txt"), "1\n")?;
        std::fs::write(repo.join("out2.txt"), "2\n")?;
        git(repo, &["add", "out1.txt", "out2.txt"])?;
        let (st, denied) = post_json(
            &app,
            &token,
            "/api/workbench/git/commit",
            json!({
                "message": "commit",
                "confirmedOutside": ["out1.txt"]
            })
            .to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::CONFLICT, "{denied}");
        assert!(denied["error"]
            .as_str()
            .is_some_and(|e| e.contains("out2.txt")));

        // Confirming both succeeds.
        let (st, ok) = post_json(
            &app,
            &token,
            "/api/workbench/git/commit",
            json!({
                "message": "commit",
                "confirmedOutside": ["out1.txt", "out2.txt"]
            })
            .to_string(),
        )
        .await?;
        assert_eq!(st, StatusCode::OK, "{ok}");
        Ok(())
    }
}
