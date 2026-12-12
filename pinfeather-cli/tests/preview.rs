#![cfg(windows)]

use rmcp::{
    ClientHandler, ServiceExt,
    model::{CallToolRequestParams, ClientConfig, ProtocolVersion},
};
use serde_json::{Value, json};
use std::{process::Stdio, time::Duration};
use tokio::{
    io::{AsyncBufReadExt, AsyncWriteExt, BufReader},
    net::windows::named_pipe::{NamedPipeServer, PipeMode, ServerOptions},
    process::Command,
    time::timeout,
};
use uuid::Uuid;

const ID: &str = "689347e6-9f48-4532-b036-f24e184bde10";
const DEADLINE: Duration = Duration::from_secs(10);

struct Host {
    pipe: NamedPipeServer,
    token: String,
}

impl Host {
    fn new() -> Self {
        let id = Uuid::new_v4().simple();
        let pipe = ServerOptions::new()
            .first_pipe_instance(true)
            .reject_remote_clients(true)
            .pipe_mode(PipeMode::Message)
            .create(format!(r"\\.\pipe\pinfeather-preview-{id}"))
            .unwrap();
        Self {
            pipe,
            token: format!("{id}.{}", Uuid::new_v4().simple()),
        }
    }

    fn cli(&self, args: &[&str]) -> Command {
        let mut cli = Command::new(env!("CARGO_BIN_EXE_pinfeather-cli"));
        cli.args(args)
            .env("PINFEATHER_TOKEN", &self.token)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        cli
    }

    async fn accept(&mut self, op: &str) {
        self.pipe.connect().await.unwrap();
        let mut line = String::new();
        BufReader::new(&mut self.pipe)
            .read_line(&mut line)
            .await
            .unwrap();
        let id = (op != "list").then_some(ID);
        let secret = self.token.split_once('.').unwrap().1;
        assert!(line.ends_with('\n'));
        assert_eq!(
            serde_json::from_str::<Value>(&line).unwrap(),
            json!({"secret": secret, "op": op, "id": id})
        );
    }

    async fn reply(&mut self, op: &str, body: &[u8]) {
        self.accept(op).await;
        self.pipe.write_all(body).await.unwrap();
        let mut tail = Vec::new();
        let _ = BufReader::new(&mut self.pipe)
            .read_until(b'\n', &mut tail)
            .await;
        assert!(tail.is_empty(), "only one request per connection");
        self.pipe.disconnect().unwrap();
    }
}

fn cases() -> [(&'static str, &'static str, Value); 3] {
    [
        ("list", "list_collections", json!([{"id":ID,"name":"示例"}])),
        (
            "read",
            "read_collection",
            json!({"id":ID,"name":"示例","text":"一\n\n二"}),
        ),
        (
            "markdown",
            "export_markdown",
            json!({"id":ID,"name":"示例","markdown":"# 一\n\n二"}),
        ),
    ]
}

fn ok(data: &Value) -> String {
    format!("{}\n", json!({"ok":true,"data":data}))
}

#[tokio::test]
async fn cli_returns_only_requested_data() {
    let mut host = Host::new();
    for (op, _, data) in cases() {
        let args = if op == "list" { vec![op] } else { vec![op, ID] };
        let mut command = host.cli(&args);
        let reply = ok(&data);
        let output = timeout(DEADLINE, async {
            tokio::join!(command.output(), host.reply(op, reply.as_bytes()))
                .0
                .unwrap()
        })
        .await
        .unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
        assert_eq!(
            serde_json::from_slice::<Value>(&output.stdout).unwrap(),
            data
        );
    }
}

#[tokio::test]
async fn cli_fails_closed_on_untrusted_host_errors_and_wrong_scope() {
    for body in [
        json!({"ok":false,"error":"do-not-echo"}),
        json!([true,{"id":ID,"name":"x","text":"do-not-echo"}]),
        json!({"ok":true,"data":[ID,"x","do-not-echo"]}),
        json!({"ok":false,"data":{"id":ID,"name":"x","text":"do-not-echo"}}),
        json!({"ok":true,"data":{"id":Uuid::new_v4().to_string(),"name":"x","text":"do-not-echo"}}),
        json!({"ok":true,"data":{"id":ID,"name":"x","text":"x","history":"do-not-echo"}}),
    ] {
        let mut host = Host::new();
        let mut command = host.cli(&["read", ID]);
        let reply = format!("{body}\n");
        let output = timeout(DEADLINE, async {
            tokio::join!(command.output(), host.reply("read", reply.as_bytes()))
                .0
                .unwrap()
        })
        .await
        .unwrap();
        assert!(!output.status.success());
        assert!(output.stdout.is_empty());
        assert!(
            !String::from_utf8(output.stderr)
                .unwrap()
                .contains("do-not-echo")
        );
    }
}

#[tokio::test]
async fn stalled_pipe_times_out() {
    let mut host = Host::new();
    let mut command = host.cli(&["list"]);
    let output = timeout(DEADLINE, async {
        tokio::join!(command.output(), host.accept("list"))
            .0
            .unwrap()
    })
    .await
    .unwrap();
    assert!(!output.status.success());
    assert!(output.stdout.is_empty());
    assert!(
        String::from_utf8(output.stderr)
            .unwrap()
            .contains("timed out")
    );
}

#[tokio::test]
async fn sdk_negotiates_calls_only_three_read_only_tools_and_exits_on_eof() {
    timeout(DEADLINE, async {
        let mut host = Host::new();
        let mut child = host.cli(&["mcp"]).stdin(Stdio::piped()).spawn().unwrap();
        let client =
            ().serve((child.stdout.take().unwrap(), child.stdin.take().unwrap()))
                .await
                .unwrap();
        let tools = client.list_all_tools().await.unwrap();
        assert_eq!(tools.len(), 3);
        for (op, name, data) in cases() {
            let tool = tools.iter().find(|tool| tool.name == name).unwrap();
            assert_eq!(
                tool.annotations.as_ref().unwrap().read_only_hint,
                Some(true)
            );
            let mut call = CallToolRequestParams::new(name);
            if op != "list" {
                call = call.with_arguments(json!({"id":ID}).as_object().unwrap().clone());
            }
            let reply = ok(&data);
            let result = tokio::join!(client.call_tool(call), host.reply(op, reply.as_bytes()))
                .0
                .unwrap();
            assert_ne!(result.is_error, Some(true));
            let text = &result.content[0].as_text().unwrap().text;
            assert_eq!(serde_json::from_str::<Value>(text).unwrap(), data);
        }
        for (name, args) in [
            ("read_collection", json!({"id":ID,"extra":"do-not-echo"})),
            ("read_collection", json!({"id":"bad"})),
            ("list_collections", json!({"id":ID})),
            ("read_history", json!({})),
        ] {
            let error = client
                .call_tool(
                    CallToolRequestParams::new(name)
                        .with_arguments(args.as_object().unwrap().clone()),
                )
                .await
                .unwrap_err();
            assert!(!error.to_string().contains("do-not-echo"));
        }
        let result = tokio::join!(
            client.call_tool(CallToolRequestParams::new("list_collections")),
            host.reply("list", b"{\"ok\":false,\"error\":\"do-not-echo\"}\n")
        )
        .0
        .unwrap();
        assert_eq!(result.is_error, Some(true));
        assert!(
            !result.content[0]
                .as_text()
                .unwrap()
                .text
                .contains("do-not-echo")
        );
        client.cancel().await.unwrap();
        let output = child.wait_with_output().await.unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn response_limit_includes_newline_and_refuses_partial_data() {
    const LIMIT: usize = 8 * 1024 * 1024;
    for len in [LIMIT, LIMIT + 1] {
        let mut host = Host::new();
        let mut command = host.cli(&["read", ID]);
        let mut body = ok(&json!({"id":ID,"name":"x","text":""}));
        let text = "x".repeat(len - body.len());
        body = ok(&json!({"id":ID,"name":"x","text":text}));
        assert_eq!(body.len(), len);
        let output = timeout(DEADLINE, async {
            tokio::join!(command.output(), host.reply("read", body.as_bytes()))
                .0
                .unwrap()
        })
        .await
        .unwrap();
        if len == LIMIT {
            assert!(output.status.success());
            assert_eq!(
                serde_json::from_slice::<Value>(&output.stdout).unwrap()["text"]
                    .as_str()
                    .unwrap()
                    .len(),
                text.len()
            );
        } else {
            assert!(!output.status.success());
            assert!(output.stdout.is_empty());
        }
    }
}

struct LegacyClient;

impl ClientHandler for LegacyClient {
    fn get_info(&self) -> ClientConfig {
        let mut info = ClientConfig::default();
        info.protocol_version = ProtocolVersion::V_2024_11_05;
        info
    }
}

#[tokio::test]
async fn legacy_sdk_negotiates_its_version_and_missing_host_returns_tool_error() {
    timeout(DEADLINE, async {
        let host = Host::new();
        let mut child = host.cli(&["mcp"]).stdin(Stdio::piped()).spawn().unwrap();
        drop(host);
        let client = LegacyClient
            .serve((child.stdout.take().unwrap(), child.stdin.take().unwrap()))
            .await
            .unwrap();
        let peer = client.peer_info().unwrap();
        assert_eq!(peer.protocol_version, ProtocolVersion::V_2024_11_05);
        assert_eq!(
            serde_json::to_value(&peer.capabilities).unwrap(),
            json!({"tools":{}})
        );
        let result = client
            .call_tool(CallToolRequestParams::new("list_collections"))
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
        client.cancel().await.unwrap();
        let output = child.wait_with_output().await.unwrap();
        assert!(output.status.success());
        assert!(output.stderr.is_empty());
    })
    .await
    .unwrap();
}

async fn raw_requests(
    host: &mut Host,
    count: u64,
) -> (
    tokio::process::Child,
    BufReader<tokio::process::ChildStdout>,
) {
    let mut child = host.cli(&["mcp"]).stdin(Stdio::piped()).spawn().unwrap();
    let input = child.stdin.as_mut().unwrap();
    let mut output = BufReader::new(child.stdout.take().unwrap());
    let init = json!({
        "jsonrpc":"2.0","id":0,"method":"initialize",
        "params":{"protocolVersion":"2025-11-25","capabilities":{},"clientInfo":{"name":"bounded","version":"1"}}
    });
    input
        .write_all(format!("{init}\n").as_bytes())
        .await
        .unwrap();
    let mut line = String::new();
    output.read_line(&mut line).await.unwrap();
    assert_eq!(
        serde_json::from_str::<Value>(&line).unwrap()["result"]["protocolVersion"],
        "2025-11-25"
    );
    input
        .write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n")
        .await
        .unwrap();
    for id in 1..=count {
        let request = json!({
            "jsonrpc":"2.0","id":id,"method":"tools/call",
            "params":{"name":"read_collection","arguments":{"id":ID}}
        });
        input
            .write_all(format!("{request}\n").as_bytes())
            .await
            .unwrap();
    }
    (child, output)
}

async fn pipelined_reads(
    host: &mut Host,
    count: u64,
) -> (
    tokio::process::Child,
    BufReader<tokio::process::ChildStdout>,
) {
    let (child, mut output) = raw_requests(host, count).await;
    // Larger than the stdio pipe. Wait for actual response bytes, keeping the reader open.
    let reply = ok(&json!({"id":ID,"name":"test","text":"x".repeat(512*1024)}));
    host.reply("read", reply.as_bytes()).await;
    assert!(!output.fill_buf().await.unwrap().is_empty());
    (child, output)
}

#[tokio::test]
async fn blocked_stdout_limits_host_reads_then_resumes_without_lost_requests() {
    timeout(DEADLINE, async {
        let mut host = Host::new();
        let (mut child, mut output) = pipelined_reads(&mut host, 4).await;
        if timeout(Duration::from_millis(500), host.pipe.connect())
            .await
            .is_ok()
        {
            child.kill().await.unwrap();
            panic!("another snapshot was requested while stdout was full");
        }
        for id in 1..=4 {
            if id != 1 {
                let reply = ok(&json!({"id":ID,"name":"test","text":"next"}));
                host.reply("read", reply.as_bytes()).await;
            }
            let mut line = String::new();
            output.read_line(&mut line).await.unwrap();
            let response: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(response["id"], id);
            assert_eq!(response["result"]["isError"], false);
        }
        drop(child.stdin.take());
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn eof_while_stdout_is_full_exits_even_with_the_reader_open() {
    let mut host = Host::new();
    let (mut child, _reader) = timeout(DEADLINE, pipelined_reads(&mut host, 1))
        .await
        .unwrap();
    drop(child.stdin.take());
    let Ok(result) = timeout(Duration::from_secs(8), child.wait()).await else {
        child.kill().await.unwrap();
        panic!("MCP child hung after EOF with stdout full");
    };
    assert!(
        !result.unwrap().success(),
        "partial response cannot report success"
    );
}

#[tokio::test]
async fn cancellation_releases_a_running_request_without_writing_its_response() {
    timeout(DEADLINE, async {
        let mut host = Host::new();
        let (mut child, mut output) = raw_requests(&mut host, 1).await;
        host.accept("read").await;
        let cancel =
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}});
        let ping = json!({"jsonrpc":"2.0","method":"ping","id":2});
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("{cancel}\n{ping}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        timeout(Duration::from_secs(2), output.read_line(&mut line))
            .await
            .unwrap()
            .unwrap();
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["id"], 2);
        drop(child.stdin.take());
        assert!(child.wait().await.unwrap().success());
        assert_eq!(output.read_line(&mut String::new()).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn queued_ping_does_not_hide_cancellation_of_the_running_read() {
    timeout(DEADLINE, async {
        let mut host = Host::new();
        let (mut child, mut output) = raw_requests(&mut host, 1).await;
        host.accept("read").await;
        let ping = json!({"jsonrpc":"2.0","method":"ping","id":2});
        let cancel =
            json!({"jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":1}});
        child
            .stdin
            .as_mut()
            .unwrap()
            .write_all(format!("{ping}\n{cancel}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        if timeout(Duration::from_secs(2), output.read_line(&mut line))
            .await
            .is_err()
        {
            child.kill().await.unwrap();
            panic!("cancel notification blocked behind queued ping");
        }
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["id"], 2);
        drop(child.stdin.take());
        assert!(child.wait().await.unwrap().success());
        assert_eq!(output.read_line(&mut String::new()).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn immediate_eof_after_a_read_requires_a_response_or_failed_exit() {
    let mut host = Host::new();
    let (mut child, mut output) = timeout(DEADLINE, raw_requests(&mut host, 1)).await.unwrap();
    drop(child.stdin.take());
    timeout(Duration::from_secs(2), host.accept("read"))
        .await
        .unwrap();
    let Ok(status) = timeout(Duration::from_secs(8), child.wait()).await else {
        child.kill().await.unwrap();
        panic!("stalled host kept MCP child alive");
    };
    if status.unwrap().success() {
        let mut line = String::new();
        output.read_line(&mut line).await.unwrap();
        assert!(!line.is_empty(), "successful EOF dropped the response");
        let response: Value = serde_json::from_str(&line).unwrap();
        assert_eq!(response["id"], 1);
        assert_eq!(response["result"]["isError"], true);
    }
}

#[tokio::test]
async fn queued_read_can_be_cancelled_before_it_reaches_the_host() {
    timeout(DEADLINE, async {
        let mut host = Host::new();
        let (mut child, mut output) = raw_requests(&mut host, 2).await;
        host.accept("read").await;
        // Cancel the queued read, then the active one. No handler should read again.
        let input = child.stdin.as_mut().unwrap();
        for id in [2, 1] {
            let cancel = json!({
                "jsonrpc":"2.0","method":"notifications/cancelled","params":{"requestId":id}
            });
            input
                .write_all(format!("{cancel}\n").as_bytes())
                .await
                .unwrap();
        }
        let ping = json!({"jsonrpc":"2.0","method":"ping","id":3});
        input
            .write_all(format!("{ping}\n").as_bytes())
            .await
            .unwrap();
        let mut line = String::new();
        if timeout(Duration::from_secs(2), output.read_line(&mut line))
            .await
            .is_err()
        {
            child.kill().await.unwrap();
            panic!("queued cancellation was not processed");
        }
        assert_eq!(serde_json::from_str::<Value>(&line).unwrap()["id"], 3);
        drop(child.stdin.take());
        assert!(child.wait().await.unwrap().success());
        assert_eq!(output.read_line(&mut String::new()).await.unwrap(), 0);
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn queue_overflow_closes_the_session_without_reading_another_snapshot() {
    let mut host = Host::new();
    let (mut child, _output) = timeout(DEADLINE, raw_requests(&mut host, 10))
        .await
        .unwrap();
    let Ok(status) = timeout(Duration::from_secs(2), child.wait()).await else {
        child.kill().await.unwrap();
        panic!("overloaded session did not fail closed");
    };
    assert!(!status.unwrap().success());
}

#[tokio::test]
async fn eof_drains_a_full_queue_in_order_when_the_host_replies() {
    timeout(DEADLINE, async {
        let mut host = Host::new();
        let (mut child, mut output) = raw_requests(&mut host, 9).await;
        drop(child.stdin.take());
        let reply = ok(&json!({"id":ID,"name":"test","text":"ok"}));
        for id in 1..=9 {
            host.reply("read", reply.as_bytes()).await;
            let mut line = String::new();
            output.read_line(&mut line).await.unwrap();
            let response: Value = serde_json::from_str(&line).unwrap();
            assert_eq!(response["id"], id);
            assert_eq!(response["result"]["isError"], false);
        }
        assert!(child.wait().await.unwrap().success());
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn eof_does_not_restart_the_drain_deadline_for_each_waiting_read() {
    let mut host = Host::new();
    let (mut child, mut output) = timeout(DEADLINE, raw_requests(&mut host, 2)).await.unwrap();
    drop(child.stdin.take());
    timeout(Duration::from_secs(2), host.accept("read"))
        .await
        .unwrap();
    // Keep the only pipe busy. The first read times out and the next cannot connect.
    let Ok(status) = timeout(Duration::from_secs(8), child.wait()).await else {
        child.kill().await.unwrap();
        panic!("drain restarted for queued read");
    };
    assert!(!status.unwrap().success());
    let mut line = String::new();
    output.read_line(&mut line).await.unwrap();
    let response: Value = serde_json::from_str(&line).unwrap();
    assert_eq!(response["id"], 1);
    assert_eq!(response["result"]["isError"], true);
}
