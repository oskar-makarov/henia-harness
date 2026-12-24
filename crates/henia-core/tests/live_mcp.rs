//! Explicit, preprovisioned live MCP fixtures. Nothing is installed by this test.
//! HENIA_LIVE_MCP=1, HENIA_LIVE_MCP_NODE, HENIA_LIVE_MCP_FILESYSTEM and
//! HENIA_LIVE_MCP_EVERYTHING name existing absolute executables/entrypoints.
//! HENIA_LIVE_MCP_FIXTURES optionally selects a comma-separated subset of
//! filesystem,everything,streamableHttp,sse,fetch. A partial run is labelled.
//! Fetch requires HENIA_LIVE_MCP_FETCH_COMMAND and JSON HENIA_LIVE_MCP_FETCH_ARGS.

use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use futures_util::FutureExt;
use henia_core::acp::{Connection, Incoming, RpcError};
use henia_core::agents::Launch;
use henia_core::data::DataDir;
use henia_core::mcp::{Client, McpConfig};
use henia_core::App;
use henia_protocol::{Command, McpServerInput, McpStatus, McpTransport, ProcessKind, ResponseData};
use serde_json::{json, Value};
use tokio::sync::mpsc;
use tokio::task::JoinHandle;
use tokio_util::sync::CancellationToken;

type Check<T = ()> = Result<T, String>;
const CASES: [&str; 5] = ["filesystem", "everything", "streamableHttp", "sse", "fetch"];
const HELLO: &str = "hello from henia";
const HTTP_HELPER: &str = r#"
import { pathToFileURL } from 'node:url';
if (Number(process.versions.node.split('.')[0]) < 24) throw new Error('Fixture requires Node 24 or newer');
const [factory, nonce, mode] = process.argv.slice(2);
if (!['streamableHttp', 'sse'].includes(mode) || !/^[a-f0-9]{32}$/.test(nonce))
  throw new Error('Invalid own fixture arguments');
const { createApp } = await import(pathToFileURL(factory).href);
const created = createApp();
const app = created.app ?? created;
const server = app.listen({ host: '127.0.0.1', port: 0 }, () => {
  const address = server.address();
  if (!address || address.address !== '127.0.0.1' || !address.port) process.exit(1);
  process.stdout.write(JSON.stringify({ jsonrpc: '2.0', method: 'henia/live_fixture_ready',
    params: { nonce, mode, host: address.address, port: address.port, pid: process.pid } }) + '\n');
});
server.once('error', () => process.exit(1));
"#;

fn require(condition: bool, message: &str) -> Check {
    if condition {
        Ok(())
    } else {
        Err(message.into())
    }
}

fn absolute_file(name: &str) -> Check<PathBuf> {
    let path = PathBuf::from(std::env::var(name).map_err(|_| format!("BLOCKED missing {name}"))?);
    require(
        path.is_absolute() && path.is_file(),
        &format!("BLOCKED invalid {name}"),
    )?;
    Ok(path)
}

fn package_entry(name: &str, package: &str, version: &str) -> Check<PathBuf> {
    let entry = absolute_file(name)?;
    require(
        entry.file_name().is_some_and(|n| n == "index.js"),
        "Expected installed dist/index.js",
    )?;
    let root = entry
        .parent()
        .and_then(Path::parent)
        .ok_or("Invalid fixture entrypoint")?;
    let metadata: Value = serde_json::from_slice(
        &fs::read(root.join("package.json")).map_err(|_| "Cannot read fixture package metadata")?,
    )
    .map_err(|_| "Invalid package metadata")?;
    require(
        metadata["name"] == package && metadata["version"] == version,
        "Unexpected fixture package/version",
    )?;
    Ok(entry)
}

async fn api(app: &App, command: Command) -> Check<ResponseData> {
    tokio::time::timeout(Duration::from_secs(30), app.handle(command))
        .await
        .map_err(|_| "App MCP operation timed out")?
        .map_err(|_| "App MCP operation failed".into())
}

async fn rpc(connection: &Connection, method: &str, params: Value) -> Check<Value> {
    tokio::time::timeout(Duration::from_secs(10), connection.request(method, params))
        .await
        .map_err(|_| format!("Fixture {method} timed out"))?
        .map_err(|_| format!("Fixture {method} failed"))
}

#[derive(Default)]
struct Owned {
    connections: Vec<Arc<Connection>>,
    receivers: Vec<JoinHandle<()>>,
    clients: Vec<Arc<Client>>,
    ports: Vec<u16>,
}

impl Owned {
    fn spawn(
        &mut self,
        launch: &Launch,
        cwd: &Path,
    ) -> Check<(Arc<Connection>, mpsc::UnboundedReceiver<Incoming>)> {
        let (connection, incoming) = Connection::spawn(launch, cwd, ProcessKind::Mcp)
            .map_err(|_| "Own fixture startup failed")?;
        self.connections.push(connection.clone());
        Ok((connection, incoming))
    }

    fn drain(
        &mut self,
        connection: Arc<Connection>,
        mut incoming: mpsc::UnboundedReceiver<Incoming>,
    ) {
        self.receivers.push(tokio::spawn(async move {
            loop {
                tokio::select! {
                    _ = connection.closed.cancelled() => break,
                    message = incoming.recv() => match message {
                        Some(Incoming::Drain { done }) => { let _ = done.send(()); },
                        Some(Incoming::Request { id, method, .. }) => {
                            let result = match method.as_str() {
                                "ping" => Ok(json!({})),
                                "roots/list" => Ok(json!({"roots":[]})),
                                _ => Err(RpcError { code: -32601, message: "Unsupported fixture client request".into(), data: Value::Null }),
                            };
                            connection.respond(id, result);
                        },
                        Some(_) => {},
                        None => break,
                    }
                }
            }
        }));
    }
}

fn ready_port(params: &Value, nonce: &str, mode: &str, pid: u32) -> Check<u16> {
    require(
        matches!(mode, "streamableHttp" | "sse"),
        "Unexpected HTTP fixture mode",
    )?;
    require(
        params["nonce"] == nonce
            && params["mode"] == mode
            && params["host"] == "127.0.0.1"
            && params["pid"].as_u64() == Some(u64::from(pid)),
        "Foreign or malformed fixture readiness",
    )?;
    let port = params["port"]
        .as_u64()
        .and_then(|p| u16::try_from(p).ok())
        .filter(|p| *p != 0)
        .ok_or("Invalid actual fixture port")?;
    Ok(port)
}

async fn http_fixture(
    owned: &mut Owned,
    node: &Path,
    entry: &Path,
    cwd: &Path,
    mode: &str,
) -> Check<McpTransport> {
    let (factory, endpoint) = match mode {
        "streamableHttp" => ("streamableHttp.js", "mcp"),
        "sse" => ("sse.js", "sse"),
        _ => return Err("Unknown HTTP fixture mode".into()),
    };
    let factory = entry
        .parent()
        .ok_or("Missing fixture dist")?
        .join("transports")
        .join(factory);
    require(factory.is_file(), "Missing provisioned factory")?;
    let nonce = uuid::Uuid::new_v4().simple().to_string();
    let helper = cwd.join(format!("http-{nonce}.mjs"));
    fs::write(&helper, HTTP_HELPER).map_err(|_| "Cannot write own factory helper")?;
    let launch = Launch {
        name: format!("live-http-{nonce}"),
        program: node.to_path_buf(),
        args: vec![
            helper.display().to_string(),
            factory.display().to_string(),
            nonce.clone(),
            mode.into(),
        ],
        env: vec![],
    };
    let (connection, mut incoming) = owned.spawn(&launch, cwd)?;
    let pid = henia_core::process::list()
        .iter()
        .find(|p| p.label == launch.name)
        .map(|p| p.pid)
        .ok_or("Own fixture PID was not registered")?;
    let port = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::select! {
            _ = connection.closed.cancelled() => Err("Fixture closed before readiness".to_string()),
            message = incoming.recv() => match message {
                Some(Incoming::Notification { method, params, .. }) if method == "henia/live_fixture_ready" =>
                    ready_port(&params, &nonce, mode, pid),
                _ => Err("Expected one own fixture readiness notification".into()),
            }
        }
    }).await.map_err(|_| "Own factory readiness timed out")??;
    require(
        !connection.closed.is_cancelled(),
        "Ready fixture already closed",
    )?;
    owned.ports.push(port);
    owned.drain(connection, incoming);
    let url = format!("http://127.0.0.1:{port}/{endpoint}");
    Ok(if mode == "sse" {
        McpTransport::Sse { url }
    } else {
        McpTransport::Http { url }
    })
}

async fn probe(owned: &mut Owned, launch: &Launch, cwd: &Path) -> Check<(Arc<Connection>, Value)> {
    let (connection, incoming) = owned.spawn(launch, cwd)?;
    owned.drain(connection.clone(), incoming);
    let init = rpc(
        &connection,
        "initialize",
        json!({
            "protocolVersion":"2025-06-18", "capabilities":{},
            "clientInfo":{"name":"henia-live-fixture","version":"1"}
        }),
    )
    .await?;
    require(
        init["capabilities"].is_object(),
        "Missing declared fixture capabilities",
    )?;
    for capability in ["tools", "resources", "prompts"] {
        if let Some(value) = init["capabilities"].get(capability) {
            require(value.is_object(), "Malformed declared fixture capability")?;
        }
    }
    connection.notify("notifications/initialized", json!({}));
    Ok((connection, init["capabilities"].clone()))
}

async fn check_server(
    app: &App,
    transport: McpTransport,
    caps: &Value,
    kind: &str,
    expected_resource: &str,
) -> Check {
    let ResponseData::McpServer { server } = api(
        app,
        Command::SaveMcpServer {
            server: McpServerInput {
                id: None,
                name: format!("live-{kind}"),
                enabled: true,
                transport,
                secrets: vec![],
            },
        },
    )
    .await?
    else {
        return Err("Expected saved MCP server".into());
    };
    require(
        server.status == McpStatus::Connected && server.error.is_none(),
        "Fixture is not Connected",
    )?;
    require(
        caps.get("tools").is_some(),
        "Expected declared tools capability",
    )?;
    let ResponseData::McpTools { tools } = api(
        app,
        Command::ListMcpTools {
            server_id: server.id.clone(),
        },
    )
    .await?
    else {
        return Err("Expected MCP tools".into());
    };
    let tool = match kind {
        "filesystem" => "read_file",
        "fetch" => "fetch",
        _ => "echo",
    };
    require(
        tools
            .iter()
            .any(|t| t.name == tool && t.full_name.starts_with("mcp__")),
        "Expected fixture tool was not exported",
    )?;
    if kind == "fetch" {
        // The pinned Fetch server declares empty resources and a URL-taking prompt.
        require(
            caps.get("prompts").is_some(),
            "Missing pinned Fetch prompt capability",
        )?;
        if caps.get("resources").is_some() {
            let ResponseData::McpResources { resources } = api(
                app,
                Command::ListMcpResources {
                    server_id: server.id.clone(),
                },
            )
            .await?
            else {
                return Err("Expected fetch resource catalogue".into());
            };
            require(
                resources.is_empty(),
                "Fetch unexpectedly declared resource entries",
            )?;
        }
        if caps.get("prompts").is_some() {
            let ResponseData::McpPrompts { prompts } = api(
                app,
                Command::ListMcpPrompts {
                    server_id: server.id.clone(),
                },
            )
            .await?
            else {
                return Err("Expected fetch prompt catalogue".into());
            };
            require(
                prompts.iter().any(|prompt| {
                    prompt.name == "fetch"
                        && prompt.arguments.len() == 1
                        && prompt.arguments[0].name == "url"
                        && prompt.arguments[0].required
                }),
                "Missing known fetch URL prompt",
            )?;
        }
        return Ok(());
    }
    if caps.get("resources").is_some() {
        let ResponseData::McpResources { resources } = api(
            app,
            Command::ListMcpResources {
                server_id: server.id.clone(),
            },
        )
        .await?
        else {
            return Err("Expected resource catalogue".into());
        };
        // Filesystem declares a template but deliberately lists no files.
        let uri = if kind == "filesystem" {
            expected_resource.to_string()
        } else {
            let uri = "demo://resource/static/document/architecture.md";
            require(
                resources.iter().any(|r| r.uri == uri),
                "Missing known static fixture resource",
            )?;
            uri.into()
        };
        let ResponseData::McpText { text } = api(
            app,
            Command::ReadMcpResource {
                server_id: server.id.clone(),
                uri,
            },
        )
        .await?
        else {
            return Err("Expected resource text".into());
        };
        let expected = if kind == "filesystem" {
            HELLO
        } else {
            expected_resource
        };
        require(
            text == expected,
            "Resource contents differ from the exact fixture",
        )?;
    }
    if caps.get("prompts").is_some() {
        let ResponseData::McpPrompts { prompts } = api(
            app,
            Command::ListMcpPrompts {
                server_id: server.id.clone(),
            },
        )
        .await?
        else {
            return Err("Expected prompt catalogue".into());
        };
        require(
            prompts
                .iter()
                .any(|p| p.name == "simple-prompt" && p.arguments.iter().all(|a| !a.required)),
            "Missing known no-argument fixture prompt",
        )?;
        let ResponseData::McpText { text } = api(
            app,
            Command::GetMcpPrompt {
                server_id: server.id,
                name: "simple-prompt".into(),
                arguments: vec![],
            },
        )
        .await?
        else {
            return Err("Expected prompt text".into());
        };
        require(
            text == "This is a simple prompt without arguments.",
            "Incorrect semantic prompt text",
        )?;
    }
    Ok(())
}

async fn fixtures(app: &App, cwd: &Path, owned: &mut Owned) -> Check {
    require(
        std::env::var_os("HENIA_LIVE_MCP").is_some(),
        "Select HENIA_LIVE_MCP explicitly",
    )?;
    let selected = std::env::var("HENIA_LIVE_MCP_FIXTURES").unwrap_or_else(|_| CASES.join(","));
    let selected: Vec<_> = selected.split(',').map(str::trim).collect();
    require(
        !selected.is_empty() && selected.iter().all(|s| CASES.contains(s)),
        "Unknown/empty fixture selection",
    )?;
    let fetch = match (
        std::env::var("HENIA_LIVE_MCP_FETCH_COMMAND").ok(),
        std::env::var("HENIA_LIVE_MCP_FETCH_ARGS").ok(),
    ) {
        (Some(_), Some(args)) => Some((
            absolute_file("HENIA_LIVE_MCP_FETCH_COMMAND")?,
            serde_json::from_str::<Vec<String>>(&args).map_err(|_| "Invalid fetch JSON argv")?,
        )),
        (None, None) => None,
        _ => return Err("BLOCKED incomplete fetch fixture command/argv".into()),
    };
    if fetch.is_none() {
        eprintln!(
            "SKIP/BLOCKED fetch: Python fixture is not provisioned; full matrix is not covered"
        );
    }
    eprintln!(
        "LIVE_MCP_SELECTED {} (only selected fixtures can pass)",
        selected.join(",")
    );
    let node = absolute_file("HENIA_LIVE_MCP_NODE")?;
    fs::write(cwd.join("hello.txt"), HELLO).map_err(|_| "Cannot write own read fixture")?;
    let mut blocked = false;
    for mode in selected {
        if mode == "fetch" && fetch.is_none() {
            blocked = true;
            continue;
        }
        let is_fs = mode == "filesystem";
        let is_fetch = mode == "fetch";
        let entry = if is_fetch {
            None
        } else {
            Some(if is_fs {
                package_entry(
                    "HENIA_LIVE_MCP_FILESYSTEM",
                    "@modelcontextprotocol/server-filesystem",
                    "2.4.0",
                )?
            } else {
                package_entry(
                    "HENIA_LIVE_MCP_EVERYTHING",
                    "@modelcontextprotocol/server-everything",
                    "2.3.1",
                )?
            })
        };
        let launch = if let Some(entry) = &entry {
            Launch {
                name: format!("live-probe-{}", uuid::Uuid::new_v4().simple()),
                program: node.clone(),
                args: if is_fs {
                    vec![
                        entry.display().to_string(),
                        "--read-only".into(),
                        cwd.display().to_string(),
                    ]
                } else {
                    vec![entry.display().to_string(), "stdio".into()]
                },
                env: vec![],
            }
        } else {
            let (program, args) = fetch.as_ref().ok_or("Missing fetch fixture")?;
            Launch {
                name: "live-fetch-probe".into(),
                program: program.clone(),
                args: args.clone(),
                env: vec![],
            }
        };
        let (connection, caps) = probe(owned, &launch, cwd).await?;
        if is_fs && caps.get("resources").is_some() {
            let templates = rpc(&connection, "resources/templates/list", json!({})).await?;
            require(
                templates["resourceTemplates"]
                    .as_array()
                    .is_some_and(|items| {
                        items
                            .iter()
                            .any(|item| item["uriTemplate"] == "file://{+path}")
                    }),
                "Missing declared filesystem resource template",
            )?;
        }
        let transport = if matches!(mode, "streamableHttp" | "sse") {
            http_fixture(
                owned,
                &node,
                entry.as_ref().ok_or("Missing HTTP factory entry")?,
                cwd,
                mode,
            )
            .await?
        } else {
            McpTransport::Stdio {
                command: launch.program.display().to_string(),
                args: launch.args.clone(),
                cwd: Some(cwd.display().to_string()),
            }
        };
        let expected_resource = if is_fs {
            reqwest::Url::from_file_path(cwd.join("hello.txt"))
                .map_err(|_| "Invalid fixture file URI")?
                .to_string()
        } else if is_fetch {
            String::new()
        } else {
            fs::read_to_string(
                entry
                    .as_ref()
                    .unwrap()
                    .parent()
                    .unwrap()
                    .join("docs/architecture.md"),
            )
            .map_err(|_| "Missing provisioned static resource")?
        };
        check_server(
            app,
            transport.clone(),
            &caps,
            if is_fs {
                "filesystem"
            } else if is_fetch {
                "fetch"
            } else {
                mode
            },
            &expected_resource,
        )
        .await?;
        if !is_fetch {
            let marker = format!("own-live-{}", uuid::Uuid::new_v4().simple());
            let (tool, arguments, expected) = if is_fs {
                (
                    "read_file",
                    json!({"path":cwd.join("hello.txt")}),
                    HELLO.to_string(),
                )
            } else {
                ("echo", json!({"message":marker}), format!("Echo: {marker}"))
            };
            let params = json!({"name":tool,"arguments":arguments});
            let result = if matches!(mode, "streamableHttp" | "sse") {
                let config = McpConfig {
                    id: format!("live-client-{}", uuid::Uuid::new_v4().simple()),
                    name: "Own live tool client".into(),
                    enabled: true,
                    transport,
                    secret_names: vec![],
                    oauth: false,
                    imported_from: None,
                };
                let pool = Arc::new(henia_core::pool::Pool::default());
                let client = Arc::new(
                    tokio::time::timeout(
                        Duration::from_secs(30),
                        Client::connect(&config, &[], None, &pool, &CancellationToken::new()),
                    )
                    .await
                    .map_err(|_| "Tool client startup timed out")?
                    .map_err(|_| "Tool client startup failed")?,
                );
                owned.clients.push(client.clone());
                tokio::time::timeout(
                    Duration::from_secs(10),
                    client.request("tools/call", params),
                )
                .await
                .map_err(|_| "HTTP/SSE tool call timed out")?
                .map_err(|_| "HTTP/SSE tool call failed")?
            } else {
                rpc(&connection, "tools/call", params).await?
            };
            require(
                result["isError"] != true
                    && result["content"].as_array().is_some_and(|c| {
                        c.len() == 1 && c[0]["type"] == "text" && c[0]["text"] == expected
                    }),
                "Fixture tool did not return exact expected contents",
            )?;
        } else {
            eprintln!("FETCH_CATALOG_ONLY: no external URL was requested");
        }
        eprintln!("LIVE_MCP_CASE_OK {mode}");
    }
    require(
        !blocked,
        "BLOCKED fetch fixture missing; full matrix cannot pass",
    )
}

#[tokio::test]
#[ignore]
async fn popular_servers_work() {
    let data = tempfile::tempdir().unwrap();
    let files = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let mut owned = Owned::default();
    let outcome = tokio::time::timeout(
        Duration::from_secs(240),
        std::panic::AssertUnwindSafe(fixtures(&app, files.path(), &mut owned)).catch_unwind(),
    )
    .await;
    // Clients first on every exit path; only then terminate the owned server trees.
    let mut clean = tokio::time::timeout(Duration::from_secs(30), app.close())
        .await
        .is_ok();
    for client in &owned.clients {
        clean &= tokio::time::timeout(Duration::from_secs(15), client.shutdown())
            .await
            .is_ok();
    }
    owned.clients.clear();
    for connection in &owned.connections {
        clean &= tokio::time::timeout(Duration::from_secs(20), connection.shutdown())
            .await
            .is_ok();
    }
    for mut receiver in owned.receivers.drain(..) {
        match tokio::time::timeout(Duration::from_secs(5), &mut receiver).await {
            Ok(Ok(())) => {}
            Ok(Err(_)) => clean = false,
            Err(_) => {
                clean = false;
                receiver.abort();
                let _ = tokio::time::timeout(Duration::from_secs(5), receiver).await;
            }
        }
    }
    if !clean {
        henia_core::process::stop_all();
    }
    let remaining = henia_core::process::list();
    for port in &owned.ports {
        clean &= matches!(
            tokio::time::timeout(Duration::from_secs(5), async {
                loop {
                    if let Ok(listener) = tokio::net::TcpListener::bind(("127.0.0.1", *port)).await
                    {
                        drop(listener);
                        break;
                    }
                    tokio::time::sleep(Duration::from_millis(20)).await;
                }
            })
            .await,
            Ok(())
        );
    }
    drop(owned);
    drop(app);
    assert!(
        clean && remaining.is_empty(),
        "Own MCP fixture cleanup failed"
    );
    match outcome {
        Ok(Ok(result)) => result.expect("Selected live MCP fixture checks failed"),
        Ok(Err(panic)) => std::panic::resume_unwind(panic),
        Err(_) => panic!("Live MCP scenario exceeded 240 seconds"),
    }
}

#[test]
fn factory_readiness_rejects_foreign_identity_or_non_loopback_port() {
    let good = json!({"nonce":"own","mode":"sse","host":"127.0.0.1","port":41871,"pid":42});
    assert_eq!(ready_port(&good, "own", "sse", 42).unwrap(), 41871);
    assert!(ready_port(&good, "other", "sse", 42).is_err());
    assert!(ready_port(&good, "own", "streamableHttp", 42).is_err());
    assert!(ready_port(&good, "own", "sse", 43).is_err());
    for (key, value) in [
        ("host", json!("0.0.0.0")),
        ("port", json!(0)),
        ("port", json!(65536)),
        ("port", json!(1.5)),
    ] {
        let mut bad = good.clone();
        bad[key] = value;
        assert!(ready_port(&bad, "own", "sse", 42).is_err());
    }
}
