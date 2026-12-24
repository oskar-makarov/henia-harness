//! `henia-core serve` runs the local server, `henia-core chat` is a plain terminal client
//! for trying the agent by hand.

use std::io::Write;
use std::process::ExitCode;
use std::sync::Arc;

use henia_core::data::DataDir;
use henia_core::{server, App};
use henia_protocol::{
    Command, Event, PermissionDecision, PermissionMode, ProviderInput, ProviderKind, ResponseData,
    ToolResult, PROTOCOL_VERSION,
};
use tokio::io::{AsyncBufReadExt, BufReader, Lines, Stdin};

const USAGE: &str = "\
Usage:
  henia-core serve [--port N]
      Start the local WebSocket server. Prints one JSON line with the port and the access token.

  henia-core chat [--project DIR] [--model ID] [--mode ask|accept_edits|plan|full_access]
                  [--base-url URL] [--message TEXT]
      Talk to the agent in the terminal. Uses the Venice provider unless --base-url points
      to another OpenAI-compatible server. With --message it runs one turn and exits.

  henia-core --sandbox PROGRAM [ARGUMENTS]
      Run a program that can write only to the folders in HENIA_SANDBOX. Henia starts the
      commands of a session this way when their isolation is on.

  henia-core --mcp-bridge
      Relay stdio MCP to Henia's tools for an agent. Reads HENIA_BRIDGE_URL and
      HENIA_BRIDGE_TOKEN; Henia sets them when it starts the agent.

Data is kept in HENIA_DATA_DIR, or in a `data` folder next to the executable, or in the
data folder of the operating system. The Venice key can be given as VENICE_API_KEY.

For tests, `serve` reads HENIA_MEMORY_URL (the memory server), HENIA_TELEMETRY_BASE (the
usage data server), HENIA_TELEMETRY_EVERY_MS (send what waits this often), HENIA_BRIDGE_EXE
(the binary agents run as the stdio relay) and HENIA_BRIDGE_STDIO=1 (the relay for every agent).";

#[tokio::main]
async fn main() -> ExitCode {
    // A command of a session: this process limits itself and starts it.
    if henia_core::sandbox::is_wrapper() {
        std::process::exit(henia_core::sandbox::run_wrapper());
    }
    let args: Vec<String> = std::env::args().skip(1).collect();
    // The stdio relay an agent runs to reach Henia's tools: nothing else starts.
    if args.first().map(String::as_str) == Some(henia_core::bridge::PROXY_FLAG) {
        return match henia_core::bridge::stdio_proxy().await {
            Ok(()) => ExitCode::SUCCESS,
            Err(message) => {
                eprintln!("henia-core: {message}");
                ExitCode::FAILURE
            }
        };
    }
    henia_core::process::init();
    let result = match args.first().map(String::as_str) {
        Some("serve") => serve(&args[1..]).await,
        Some("chat") => chat(&args[1..]).await,
        _ => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(message) => {
            eprintln!("henia-core: {message}");
            ExitCode::FAILURE
        }
    }
}

/// The value following `name` among the arguments.
fn option(args: &[String], name: &str) -> Option<String> {
    let position = args.iter().position(|arg| arg == name)?;
    args.get(position + 1).cloned()
}

fn open_app() -> Result<Arc<App>, String> {
    App::open(&DataDir::locate()?)
}

async fn serve(args: &[String]) -> Result<(), String> {
    let port = match option(args, "--port") {
        Some(port) => port
            .parse()
            .map_err(|_| format!("{port} is not a port number"))?,
        None => 0,
    };
    let app = open_app()?;
    // For end-to-end tests against local stand-ins. The desktop app opens the core as a
    // library and never reads these.
    if let Ok(url) = std::env::var("HENIA_MEMORY_URL") {
        app.set_memory_url(&url)?;
    }
    // Another build of Henia as the agents' stdio relay (the desktop app as installed).
    if let Some(exe) = std::env::var_os("HENIA_BRIDGE_EXE") {
        app.set_bridge_exe(exe.into());
    }
    app.set_bridge_stdio_only(std::env::var("HENIA_BRIDGE_STDIO").is_ok_and(|v| v == "1"));
    if let Ok(base) = std::env::var("HENIA_TELEMETRY_BASE") {
        app.telemetry().set_base(&base);
    }
    if let Some(every) = std::env::var("HENIA_TELEMETRY_EVERY_MS")
        .ok()
        .and_then(|ms| ms.parse::<u64>().ok())
        .filter(|ms| *ms > 0)
    {
        let sender = app.clone();
        tokio::spawn(async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_millis(every)).await;
                sender.flush_telemetry().await;
            }
        });
    }
    let server = server::start(app.clone(), port).await?;
    // The shell that starts the core reads this line to find it.
    println!(
        "{}",
        serde_json::json!({
            "port": server.addr.port(),
            "token": server.token,
            "protocol_version": PROTOCOL_VERSION,
        })
    );
    tokio::signal::ctrl_c().await.map_err(|e| e.to_string())?;
    app.close().await;
    Ok(())
}

async fn chat(args: &[String]) -> Result<(), String> {
    let app = open_app()?;
    let project = option(args, "--project").unwrap_or_else(|| ".".into());
    let ResponseData::Session { session } = app
        .handle(Command::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            agent_id: None,
            project_path: project,
        })
        .await?
    else {
        return Err("unexpected answer to CreateSession".into());
    };
    let session_id = session.info.id;

    let mut provider_id = session.info.provider_id.unwrap_or_else(|| "venice".into());
    if let Some(base_url) = option(args, "--base-url") {
        let provider = ProviderInput {
            id: Some("cli".into()),
            name: "Command line".into(),
            kind: ProviderKind::OpenaiCompatible,
            base_url,
            api_key: None,
            role: Default::default(),
        };
        app.handle(Command::SaveProvider { provider }).await?;
        provider_id = "cli".into();
    }
    let model = option(args, "--model")
        .or(session.info.model)
        .ok_or("No model is chosen yet. Pass --model ID.")?;
    app.handle(Command::SetModel {
        session_id: session_id.clone(),
        provider_id,
        model: model.clone(),
    })
    .await?;
    if let Some(mode) = option(args, "--mode") {
        let mode: PermissionMode = serde_json::from_value(serde_json::Value::String(mode.clone()))
            .map_err(|_| format!("unknown mode {mode}"))?;
        app.handle(Command::SetPermissionMode {
            session_id: session_id.clone(),
            mode,
        })
        .await?;
    }

    let mut events = app.subscribe();
    let mut input = BufReader::new(tokio::io::stdin()).lines();
    let single = option(args, "--message");
    println!("Henia chat, model {model}. An empty line or Ctrl+C exits.");
    loop {
        let text = match &single {
            Some(text) => text.clone(),
            None => match read_line(&mut input, "\n> ").await {
                Some(text) if !text.trim().is_empty() => text,
                _ => return Ok(()),
            },
        };
        app.handle(Command::SendMessage {
            delivery: None,
            session_id: session_id.clone(),
            text,
        })
        .await?;
        let mut failed = false;
        loop {
            let (id, event) = events.recv().await.map_err(|e| e.to_string())?;
            if id != session_id {
                continue;
            }
            match event {
                Event::TextDelta { text, .. } => print_now(&text),
                Event::ToolCallStarted {
                    name, arguments, ..
                } => println!("\n[{name}] {arguments}"),
                Event::ToolCallOutput { chunk, .. } => print_now(&chunk),
                Event::ToolCallFinished {
                    result, is_error, ..
                } => println!("{}", describe(&result, is_error)),
                Event::PermissionRequested { request } => {
                    let subject = request.command.or(request.path).unwrap_or_default();
                    let prompt = format!(
                        "\nAllow {}: {subject}? [y]es, [a]lways, [n]o: ",
                        request.tool
                    );
                    let answer = read_line(&mut input, &prompt).await.unwrap_or_default();
                    let decision = match answer.trim() {
                        "y" | "yes" => PermissionDecision::AllowOnce,
                        "a" | "always" => PermissionDecision::AllowAlways { prefix: None },
                        _ => PermissionDecision::Deny,
                    };
                    app.handle(Command::ResolvePermission {
                        session_id: session_id.clone(),
                        request_id: request.request_id,
                        decision,
                    })
                    .await?;
                }
                Event::Error { message } => {
                    failed = true;
                    eprintln!("\nError: {message}");
                }
                Event::TurnFinished { usage, cost, .. } => {
                    let cost = cost.map(|usd| format!(", ${usd:.4}")).unwrap_or_default();
                    println!(
                        "\n[{} tokens in, {} out{cost}]",
                        usage.prompt_tokens, usage.completion_tokens
                    );
                    break;
                }
                _ => {}
            }
        }
        if single.is_some() {
            return if failed {
                Err("the turn failed".into())
            } else {
                Ok(())
            };
        }
    }
}

fn print_now(text: &str) {
    print!("{text}");
    let _ = std::io::stdout().flush();
}

async fn read_line(input: &mut Lines<BufReader<Stdin>>, prompt: &str) -> Option<String> {
    print_now(prompt);
    input.next_line().await.ok().flatten()
}

fn describe(result: &ToolResult, is_error: bool) -> String {
    match result {
        ToolResult::Text { text } if is_error => format!("  failed: {text}"),
        ToolResult::Text { text } => format!("  ok, {} characters", text.chars().count()),
        ToolResult::Diff { diff, .. } => diff.clone(),
        ToolResult::File {
            path, action, size, ..
        } => format!("  {action:?} {path}, {size} bytes"),
        ToolResult::Command { exit_code, .. } => match exit_code {
            Some(code) => format!("  exit code {code}"),
            None => "  killed".to_string(),
        },
        ToolResult::Browser { url, .. } => format!("  page: {url}"),
        ToolResult::AppView {
            url, width, height, ..
        } => format!("  app: {url} at {width}x{height}"),
        ToolResult::UiCheck { findings, .. } => format!("  {} problem(s)", findings.len()),
        ToolResult::Visual { screens, .. } => format!("  {} screen(s)", screens.len()),
        ToolResult::AppLogs { total, .. } => format!("  {total} log entries"),
        ToolResult::Images { images, .. } => {
            let paths: Vec<&str> = images.iter().map(|i| i.path.as_str()).collect();
            format!("  images: {}", paths.join(", "))
        }
        ToolResult::Videos { videos, .. } => format!(
            "  videos: {}",
            videos
                .iter()
                .map(|v| v.path.as_str())
                .collect::<Vec<_>>()
                .join(", ")
        ),
        ToolResult::Serial { port, lines, .. } => format!("  {port}: {} line(s)", lines.len()),
        ToolResult::Capture { shots, .. } => format!("  {} picture(s)", shots.len()),
        ToolResult::Mqtt { messages, .. } => format!("  {} message(s)", messages.len()),
        ToolResult::Simulator { state, .. } => format!("  simulator {state:?}"),
    }
}
