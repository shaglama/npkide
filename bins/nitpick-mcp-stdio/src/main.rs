#![forbid(unsafe_code)]
#![deny(missing_debug_implementations)]

mod daemon;

use std::collections::HashMap;
use std::env;
use std::io::{self, BufRead, Write};
use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::Arc;

use serde_json::{json, Value};
use tokio::sync::mpsc::{unbounded_channel, UnboundedReceiver, UnboundedSender};
use tokio::task::{AbortHandle, JoinSet};

use daemon::Daemon;

/// Tools that can take minutes: a person's reply, a compile, a proof. Each
/// runs beside the other requests, which are answered in the order they came.
const SLOW_TOOLS: [&str; 4] = [
    "ide.chat.await_user_reply",
    "nitpick.build.run_gated",
    "nitpick.graph.failsafe",
    "nitpick.verify.z3",
];

fn print_client_config(client: &str) {
    let cmd = match client {
        "codex" => "codex mcp add nitpick-ide -- nitpick-mcp-stdio --workspace .",
        "agy" => "agy mcp add nitpick-ide --command nitpick-mcp-stdio --args '--workspace .'",
        "muse" => "muse mcp register nitpick-ide --stdio 'nitpick-mcp-stdio --workspace .'",
        "claude" => "claude mcp add nitpick-ide -- nitpick-mcp-stdio --workspace .",
        "grok" => "grok mcp add nitpick-ide --command 'nitpick-mcp-stdio --workspace .'",
        _ => "nitpick-mcp-stdio --workspace .",
    };
    println!("{cmd}");
}

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn rpc_error(id: Value, code: i32, message: &str) -> String {
    json!({ "jsonrpc": "2.0", "id": id, "error": { "code": code, "message": message } }).to_string()
}

/// Reads the client's lines on a thread of their own: a blocking read must
/// not keep the process alive once the client has stopped listening.
fn read_lines() -> UnboundedReceiver<String> {
    let (send, lines) = unbounded_channel();
    std::thread::spawn(move || {
        for line in io::stdin().lock().lines() {
            let Ok(line) = line else { break };
            if send.send(line).is_err() {
                break;
            }
        }
    });
    lines
}

/// Writes one reply per line until the last sender is gone, or the client
/// stops reading.
fn write_replies(mut replies: UnboundedReceiver<String>) -> std::thread::JoinHandle<()> {
    std::thread::spawn(move || {
        let mut stdout = io::stdout().lock();
        while let Some(reply) = replies.blocking_recv() {
            if writeln!(stdout, "{reply}").is_err() || stdout.flush().is_err() {
                break;
            }
        }
    })
}

/// Answers the client's messages until it closes its end and every request it
/// made has been answered or cancelled.
async fn serve(
    daemon: Arc<Daemon>,
    mut lines: UnboundedReceiver<String>,
    replies: UnboundedSender<String>,
) {
    // Every request gets a reply carrying its own id — including when the
    // daemon answers with an HTTP error or nothing at all, which used to
    // leave the client waiting forever.
    let ask = move |daemon: Arc<Daemon>, line: String, id: Option<Value>| async move {
        let answer = daemon.ask(&line).await;
        let id = id?;
        Some(match answer {
            Ok(reply) if !reply.is_empty() => reply,
            Ok(_) => rpc_error(id, -32000, "empty response from nitpickd"),
            Err(why) => rpc_error(id, -32000, &why),
        })
    };
    let mut slow = JoinSet::new();
    let mut under_way: HashMap<String, AbortHandle> = HashMap::new();
    let (in_order, mut waiting) = unbounded_channel::<(String, Option<Value>)>();
    let ordered = tokio::spawn({
        let (daemon, replies) = (Arc::clone(&daemon), replies.clone());
        async move {
            while let Some((line, id)) = waiting.recv().await {
                if let Some(reply) = ask(Arc::clone(&daemon), line, id).await {
                    if replies.send(reply).is_err() {
                        break;
                    }
                }
            }
        }
    });
    loop {
        let line = tokio::select! {
            line = lines.recv() => line,
            // The client no longer reads: nobody is left to answer.
            () = replies.closed() => return,
        };
        let Some(line) = line else { break };
        if line.trim().is_empty() {
            continue;
        }
        let message = match serde_json::from_str::<Value>(&line) {
            Ok(message) => message,
            Err(e) => {
                let _ = replies.send(rpc_error(Value::Null, -32700, &format!("Parse error: {e}")));
                continue;
            }
        };
        if !message.is_object() {
            let _ = replies.send(rpc_error(
                Value::Null,
                -32600,
                "Invalid Request: send one JSON-RPC message per line",
            ));
            continue;
        }
        let id = message.get("id").cloned();
        let method = message["method"].as_str().unwrap_or_default();
        if method == "notifications/cancelled" {
            // Ending the task closes its connection, and with that the
            // daemon stops the work. A cancelled request gets no reply.
            if let Some(task) = under_way.remove(&message["params"]["requestId"].to_string()) {
                task.abort();
            }
        }
        let tool = message["params"]["name"].as_str().unwrap_or_default();
        match &id {
            Some(asked) if method == "tools/call" && SLOW_TOOLS.contains(&tool) => {
                let (daemon, replies) = (Arc::clone(&daemon), replies.clone());
                let key = asked.to_string();
                let request = id.clone();
                let task = slow.spawn(async move {
                    if let Some(reply) = ask(daemon, line, request).await {
                        let _ = replies.send(reply);
                    }
                });
                under_way.retain(|_, task| !task.is_finished());
                under_way.insert(key, task);
                // Finished tasks are kept until they are joined.
                while slow.try_join_next().is_some() {}
            }
            _ => {
                let _ = in_order.send((line, id));
            }
        }
    }
    drop(in_order);
    let finish = async {
        while slow.join_next().await.is_some() {}
        let _ = ordered.await;
    };
    tokio::select! {
        () = finish => {}
        () = replies.closed() => {}
    }
}

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    if args.iter().any(|a| a == "--version" || a == "-V") {
        println!("nitpick-mcp-stdio {VERSION}");
        return ExitCode::SUCCESS;
    }
    if args.iter().any(|a| a == "--help" || a == "-h") {
        println!("nitpick-mcp-stdio {VERSION}");
        println!("  nitpick-mcp-stdio [--workspace PATH]");
        println!("  nitpick-mcp-stdio print-config --client codex|agy|muse|claude|grok");
        return ExitCode::SUCCESS;
    }
    if args.first().map(String::as_str) == Some("print-config") {
        let client = args
            .windows(2)
            .find(|w| w[0] == "--client")
            .map_or("agy", |w| w[1].as_str());
        print_client_config(client);
        return ExitCode::SUCCESS;
    }

    let ws = match args.as_slice() {
        [] => None,
        [flag, value] if flag == "--workspace" && !value.is_empty() && !value.starts_with("--") => {
            Some(value.as_str())
        }
        _ => {
            eprintln!("usage: nitpick-mcp-stdio [--workspace PATH]");
            return ExitCode::from(2);
        }
    };
    let root = match ws.map(|workspace| PathBuf::from(workspace).canonicalize()) {
        Some(Ok(root)) => Some(root),
        Some(Err(e)) => {
            eprintln!(
                "nitpick-mcp-stdio: cannot open workspace {}: {e}",
                ws.unwrap_or_default()
            );
            return ExitCode::FAILURE;
        }
        None => None,
    };
    let daemon = match Daemon::find(root) {
        Ok(daemon) => Arc::new(daemon),
        Err(why) => {
            eprintln!("nitpick-mcp-stdio: {why}");
            return ExitCode::FAILURE;
        }
    };
    let (replies, written) = unbounded_channel();
    let writer = write_replies(written);
    serve(daemon, read_lines(), replies).await;
    // Every sender is gone, so the writer ends once it has written the rest.
    let _ = writer.join();
    ExitCode::SUCCESS
}
