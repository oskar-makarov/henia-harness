//! Full remote-core transport through the workspace's browser and protected platform port.
use crate::{
    app::Shared,
    browser::{self, Cdp},
    spaces,
};
use henia_protocol::{Command, Event, ResponseData, Space, SpaceEngine, SpaceProject};
use serde_json::{json, Value};
use std::sync::Arc;

pub(super) fn key(id: &str) -> String {
    format!("space-runtime:{id}")
}

pub(super) async fn sync_policy(
    cdp: &Cdp,
    space: &Space,
    url: &str,
    token: &str,
) -> Result<(), String> {
    sync_policy_logged(cdp, space, url, token, None).await
}
async fn sync_policy_logged(
    cdp: &Cdp,
    space: &Space,
    url: &str,
    token: &str,
    connection: Option<&str>,
) -> Result<(), String> {
    in_space(cdp,space,&format!(r#"const trace={};const started=performance.now();const note=(code,status)=>{{try{{if(trace)window.__heniaCoreEvent(JSON.stringify({{diagnostic:{{stage:'policy_http',code,http_status:status,elapsed_ms:Math.floor(performance.now()-started)}},connection_id:trace}}));}}catch{{}}}};try{{const response=await fetch({},{{method:'POST',signal:AbortSignal.timeout(10000),headers:{{Authorization:{},'Content-Type':'application/json'}},body:JSON.stringify({{op:'set_policy',policy:{}}})}});note(response.ok?'ok':'http_status',response.status);const value=await response.json();if(!response.ok||value.result?.saved!==true)throw Error('The workspace rules could not be saved.');(window.__heniaCoreTraceQuery??=new Map()).set({},value.result.trace_query===true);return true;}}catch(error){{note(['AbortError','TimeoutError'].includes(error?.name)?'net_timeout':error?.name==='TypeError'?'net_request':error?.name==='SyntaxError'?'json':'policy');throw error;}}"#,json!(connection),json!(format!("{}/rpc",url.trim_end_matches('/'))),json!(format!("Bearer {token}")),json!(space.policy),json!(url))).await?;
    Ok(())
}

fn diagnostic_value(
    diagnostics: &crate::diagnostics::Diagnostics,
    area: &'static str,
    context: &str,
    value: &Value,
) {
    let rules = crate::support_diagnostics::schema();
    let Some(stage) = value["stage"].as_str().and_then(|stage| {
        rules["actions"][area]
            .as_array()?
            .iter()
            .filter_map(Value::as_str)
            .find(|known| *known == stage)
    }) else {
        return;
    };
    let code = value["code"]
        .as_str()
        .and_then(crate::diagnostics::known_code)
        .unwrap_or("other");
    let mut span = diagnostics.observation(area, stage, Some(context));
    span.http_status = value["http_status"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok());
    span.close_code = value["close_code"]
        .as_u64()
        .and_then(|n| u16::try_from(n).ok());
    span.os_error = value["os_error"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok());
    span.exit_code = value["exit_code"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok());
    span.process_id = value["process_id"]
        .as_u64()
        .and_then(|n| u32::try_from(n).ok());
    span.elapsed_ms = value["elapsed_ms"].as_u64();
    span.state(code);
}
pub(super) fn diagnostic_event(
    payload: &str,
    diagnostics: &crate::diagnostics::Diagnostics,
) -> bool {
    if !payload.starts_with("{\"diagnostic\":") {
        return false;
    }
    if payload.len() > 2048 {
        return true;
    }
    let Ok(value) = serde_json::from_str::<Value>(payload) else {
        return true;
    };
    let Some(connection) = value["connection_id"]
        .as_str()
        .filter(|id| valid_connection(id))
    else {
        return true;
    };
    diagnostic_value(
        diagnostics,
        "office_runtime",
        connection,
        &value["diagnostic"],
    );
    true
}
fn valid_connection(id: &str) -> bool {
    id.len() == 36 && id.bytes().all(|c| c.is_ascii_hexdigit() || c == b'-')
}

pub(super) fn event(payload: &str, space_id: &str) -> Option<Event> {
    // The packet is already JSON, then escaped again as the binding payload.
    if payload.len() > (96 << 20) + 1024 {
        return None;
    }
    let value: Value = serde_json::from_str(payload).ok()?;
    let connection_id = value["connection_id"]
        .as_str()
        .filter(|s| valid_connection(s))?
        .to_string();
    if let Some(data) = value["data"].as_str() {
        if data.len() > 48 << 20 {
            return Some(Event::SpaceCoreClosed {
                space_id: space_id.into(),
                connection_id,
                code: 1009,
            });
        }
        Some(Event::SpaceCoreMessage {
            space_id: space_id.into(),
            connection_id,
            data: data.into(),
        })
    } else {
        Some(Event::SpaceCoreClosed {
            space_id: space_id.into(),
            connection_id,
            code: value["code"].as_u64()?.try_into().ok()?,
        })
    }
}

async fn in_space(cdp: &Cdp, space: &Space, body: &str) -> Result<Value, String> {
    let origin = browser::origin(&space.url).ok_or("Invalid workspace origin.")?;
    cdp.eval(&format!("(async()=>{{const origin={};for(let i=0;i<40&&location.origin!==origin;i++)await new Promise(r=>setTimeout(r,50));if(location.origin!==origin)throw Error('Open the workspace connection first.');{body}}})()",json!(origin))).await
}

/// What to do with a module that runs while an update for it is prepared.
#[derive(Clone, Copy, PartialEq)]
enum Restart {
    No,
    /// Only while nobody works in the space.
    Idle,
    /// On the owner's word, whatever runs there.
    Force,
}

/// A Python program as one short command: the terminal of the platform takes only so much,
/// and the scripts for the module are far longer than that leaves room for.
fn packed(program: &str) -> String {
    use base64::Engine;
    use std::io::Write;
    // A checkout on Windows may have given the scripts its own line ends.
    let program = program.replace("\\r\\n", "\\n");
    let mut zlib = flate2::write::ZlibEncoder::new(Vec::new(), flate2::Compression::best());
    zlib.write_all(program.as_bytes()).expect("in memory");
    let body = base64::engine::general_purpose::STANDARD.encode(zlib.finish().expect("in memory"));
    format!("import base64,zlib;exec(zlib.decompress(base64.b64decode('{body}')))")
}

fn bootstrap_source(shared: &Shared, restart: Restart) -> (String, bool) {
    let release = crate::office_update::cached(shared);
    let ready = release.is_some();
    let trust = serde_json::to_string(&release).expect("verified Office release");
    (packed(&bootstrap_program(&trust, restart)), ready)
}
fn bootstrap_program(trust: &str, restart: Restart) -> String {
    format!("import types,json,sys\nfrom pathlib import Path\nservice=types.ModuleType('henia_service')\nexec({},service.__dict__)\nupdate=types.ModuleType('henia_update')\nexec({},update.__dict__)\njob=types.ModuleType('henia_stage')\nexec({},job.__dict__)\nexec({},job.__dict__)\ntry:\n result=job.bootstrap_update(Path.home()/'.cache'/'henia-office',service,update,json.loads({}),{},sys.argv[1],restart={})\nexcept Exception:\n result={{'state':'error','error':'update_bootstrap'}}\nprint(json.dumps(result,separators=(',',':')))\n",
        json!(include_str!("space_service.py")),json!(include_str!("office_update.py")),json!(include_str!("space_update.py")),json!(include_str!("space_restart.py")),json!(trust),json!(env!("CARGO_PKG_VERSION")),match restart {Restart::No=>"None",Restart::Idle=>"'idle'",Restart::Force=>"'force'"})
}
async fn automatic_connection(
    shared: &Shared,
    cdp: &Cdp,
    space: &Space,
    restart: Restart,
) -> Result<(String, String, Option<String>), String> {
    let origin = browser::origin(&space.url).ok_or("Invalid workspace origin.")?;
    // One start of the module at a time: a second one would find its files and port taken.
    let gate = shared.office_updates.starting(&space.id);
    let _starting = gate.lock().await;
    let (bootstrap, update_ready) = bootstrap_source(shared, restart);
    let script = include_str!("space_connect.js")
        .replace("__WORKSPACE_ORIGIN__", &json!(origin).to_string())
        .replace(
            "__UPDATE_READY__",
            if update_ready { "true" } else { "false" },
        )
        .replace(
            "__RESTART__",
            match restart {
                Restart::No => "null",
                Restart::Idle => "'idle'",
                Restart::Force => "'force'",
            },
        )
        .replace("__SERVICE_BOOTSTRAP__", &json!(bootstrap).to_string())
        .replace(
            "__CONNECTION_PROJECTS__",
            &json!(include_str!("connection_projects.py").replace("\r\n", "\n")).to_string(),
        );
    let limit = std::time::Duration::from_secs(100);
    let result = cdp.eval_within(&script, limit).await?;
    if let Some(error) = result["error"].as_str() {
        return Err(error.into());
    }
    // The module runs, but not the version it was stopped for.
    if let (Restart::Idle | Restart::Force, Some(code)) = (restart, result["update_error"].as_str())
    {
        return Err(format!("The prepared module was not installed ({code})."));
    }
    Ok((
        result["url"]
            .as_str()
            .ok_or("The automatic connection returned no address.")?
            .into(),
        result["token"]
            .as_str()
            .ok_or("The automatic connection returned no key.")?
            .into(),
        result["update_version"]
            .as_str()
            .filter(|v| *v == env!("CARGO_PKG_VERSION"))
            .map(str::to_owned),
    ))
}

async fn runtime_status(
    cdp: &Cdp,
    space: &Space,
    url: &str,
    token: &str,
) -> Result<Option<Value>, String> {
    let value = in_space(cdp, space, &format!(r#"let response;try{{response=await fetch({},{{method:'POST',signal:AbortSignal.timeout(10000),headers:{{Authorization:{},'Content-Type':'application/json'}},body:JSON.stringify({{op:'status'}})}});}}catch{{return {{unavailable:true}};}}if([502,503,504].includes(response.status))return {{unavailable:true}};if(!response.ok)throw Error('The workspace refused the connection key ('+response.status+').');return {{status:(await response.json()).result}};"#,json!(format!("{}/rpc",url.trim_end_matches('/'))),json!(format!("Bearer {token}")))).await?;
    if value["unavailable"].as_bool() == Some(true) {
        return Ok(None);
    }
    value
        .get("status")
        .cloned()
        .map(Some)
        .ok_or("The Office bridge returned an invalid status.".into())
}

pub(super) async fn project_status(shared: &Shared, space: &Space) -> Result<Value, String> {
    let url = space
        .runtime_url
        .as_deref()
        .ok_or("Office is not connected.")?;
    let token = shared
        .secrets
        .get(&key(&space.id))
        .ok_or("Office is not connected.")?;
    let cdp = shared.spaces.cdp(&space.id).await?;
    runtime_status(&cdp, space, url, &token)
        .await?
        .ok_or("The Office bridge is unavailable.".into())
}

pub(super) async fn diagnostics(shared: &crate::app::Shared, id: &str) -> Result<Value, String> {
    let space = spaces::profile(&shared.store, id)?;
    if space.adapter == crate::ssh_space::ADAPTER {
        return crate::ssh_space::rpc(shared, &space, &json!({ "op": "diagnostics" })).await;
    }
    let url = space
        .runtime_url
        .as_deref()
        .ok_or("Office is not connected.")?;
    let token = shared
        .secrets
        .get(&key(id))
        .ok_or("Office is not connected.")?;
    let cdp = shared.spaces.cdp(id).await?;
    in_space(&cdp, &space, &format!(r#"
const response=await fetch({},{{method:'POST',signal:AbortSignal.timeout(3000),headers:{{Authorization:{},'Content-Type':'application/json'}},body:JSON.stringify({{op:'diagnostics'}})}});
const reader=response.body.getReader();const chunks=[];let size=0;
try{{while(true){{const part=await reader.read();if(part.done)break;size+=part.value.length;if(size>2097152)throw Error('Diagnostic response is too large.');chunks.push(part.value);}}}}finally{{await reader.cancel();}}
const bytes=new Uint8Array(size);let offset=0;for(const part of chunks){{bytes.set(part,offset);offset+=part.length;}}
const value=JSON.parse(new TextDecoder('utf-8',{{fatal:true}}).decode(bytes));
if(response.status===400&&value.error==='unknown operation')return {{kind:'office',status:'unsupported',records:[]}};
if(!response.ok)return {{kind:'office',status:'unavailable',records:[]}};
return value.result??{{kind:'office',status:'unavailable',records:[]}};
"#, json!(format!("{}/rpc", url.trim_end_matches('/'))), json!(format!("Bearer {token}")))).await
}

fn update_script(space: &Space, action: Value) -> Result<String, String> {
    let origin = browser::origin(&space.url).ok_or("Invalid Office origin.")?;
    Ok(include_str!("space_update.js")
        .replace("__WORKSPACE_ORIGIN__", &json!(origin).to_string())
        .replace("__UPDATE_ACTION__", &action.to_string()))
}
async fn update_action(cdp: &Cdp, space: &Space, action: Value) -> Result<Value, String> {
    tokio::time::timeout(
        std::time::Duration::from_secs(9),
        cdp.eval(&update_script(space, action)?),
    )
    .await
    .map_err(|_| "Office update helper did not answer.".to_owned())?
}
fn update_program(verified: &crate::office_update::Verified, id: &str, origin: &str) -> String {
    packed(&format!("import types,json,signal,sys\nfrom pathlib import Path\ndef _expired(*_): raise TimeoutError()\nsignal.signal(signal.SIGALRM,_expired)\nsignal.alarm(max(1,min(110,int(sys.argv[1]))))\nservice=types.ModuleType('henia_service')\nexec({},service.__dict__)\nupdate=types.ModuleType('henia_update')\nexec({},update.__dict__)\njob=types.ModuleType('henia_stage')\nexec({},job.__dict__)\nresult=job.stage_job(Path.home()/'.cache'/'henia-office',service,update,json.loads({}),{},{},{},{})\nsignal.alarm(0)\nprint(json.dumps(result,separators=(',',':')))\n",
        json!(include_str!("space_service.py")),json!(include_str!("office_update.py")),json!(include_str!("space_update.py")),
        json!(serde_json::to_string(verified).expect("verified Office descriptor")),json!(verified.version()),json!(id),json!(origin),json!(verified.asset_url())))
}
async fn cancel_update(
    shared: &Shared,
    space: &Space,
    cdp: &Cdp,
    job: &crate::office_update::RemoteJob,
) -> bool {
    let result = update_action(
        cdp,
        space,
        json!({"kind":"cancel","id":job.id,"page":job.page}),
    )
    .await;
    if result.as_ref().is_ok_and(|v| v["cleaned"] == true) {
        return crate::office_update::forget_remote(shared, &space.id, &job.id).is_ok();
    }
    let result = update_action(
        cdp,
        space,
        json!({"kind":"recover","id":job.id,"project":job.project}),
    )
    .await;
    result.is_ok_and(|v| v["cleaned"] == true)
        && crate::office_update::forget_remote(shared, &space.id, &job.id).is_ok()
}
fn paged_history_version(version: &str) -> Option<bool> {
    if !crate::support_diagnostics::version(&json!(version)) {
        return None;
    }
    let release = version.split('+').next()?;
    let mut parts = release.splitn(2, '-');
    let numbers: Vec<u64> = parts
        .next()?
        .split('.')
        .map(str::parse)
        .collect::<Result<_, _>>()
        .ok()?;
    let prerelease = parts.next().is_some();
    let [major, minor, patch] = numbers.as_slice() else {
        return None;
    };
    Some(
        (*major, *minor, *patch) > (0, 1, 35)
            || ((*major, *minor, *patch) == (0, 1, 35) && !prerelease),
    )
}

async fn running_version(shared: &Shared, space: &Space, cdp: &Cdp) -> Option<String> {
    let url = space.runtime_url.as_ref()?;
    let token = shared.secrets.get(&key(&space.id))?;
    let script = format!(
        r#"const r=await fetch({},{{method:'POST',signal:AbortSignal.timeout(8000),headers:{{Authorization:{},'Content-Type':'application/json'}},body:JSON.stringify({{op:'runtime_info'}})}});const reader=r.body.getReader();let bytes=new Uint8Array();try{{while(true){{const part=await reader.read();if(part.done)break;if(bytes.length+part.value.length>4096)throw Error('info_size');const next=new Uint8Array(bytes.length+part.value.length);next.set(bytes);next.set(part.value,bytes.length);bytes=next;}}}}finally{{await reader.cancel();}}if(!r.ok)return null;const value=JSON.parse(new TextDecoder('utf-8',{{fatal:true}}).decode(bytes));return value.result?.api===1&&value.result?.diagnostics===true?value.result.version:null;"#,
        json!(format!("{}/rpc", url.trim_end_matches('/'))),
        json!(format!("Bearer {token}"))
    );
    let value = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        in_space(cdp, space, &script),
    )
    .await
    .ok()?
    .ok()?;
    if !crate::support_diagnostics::version(&value) {
        return None;
    }
    let status = tokio::time::timeout(
        std::time::Duration::from_secs(3),
        runtime_status(cdp, space, url, &token),
    )
    .await
    .ok()?
    .ok()??;
    (status["running"] == true).then(|| value.as_str().unwrap().to_owned())
}

pub(crate) async fn stage_update(
    shared: &Arc<Shared>,
    space: &Space,
    verified: &crate::office_update::Verified,
    stop: tokio_util::sync::CancellationToken,
) -> (
    henia_protocol::SpaceRuntimeUpdateState,
    Option<henia_protocol::SpaceRuntimeUpdateCode>,
    Option<String>,
) {
    use henia_protocol::{SpaceRuntimeUpdateCode as Code, SpaceRuntimeUpdateState as State};
    let opened = tokio::select! {
        _=stop.cancelled()=>return (State::Error,Some(Code::Cancelled),None),
        result=tokio::time::timeout(std::time::Duration::from_secs(5),shared.spaces.cdp(&space.id))=>result,
    };
    let cdp = match opened {
        Ok(Ok(cdp)) => cdp,
        _ => return (State::Error, Some(Code::Network), None),
    };
    tokio::select! {
        result=stage_update_inner(shared,space,verified,stop.clone(),&cdp)=>result,
        _=stop.cancelled()=>{
            let cleaned=match crate::office_update::remote_job(shared,&space.id) {
                Ok(Some(job))=>cancel_update(shared,space,&cdp,&job).await,
                Ok(None)=>true,Err(_)=>false,
            };
            (State::Error,Some(if cleaned {Code::Cancelled}else{Code::CleanupRequired}),None)
        },
    }
}
async fn stage_update_inner(
    shared: &Arc<Shared>,
    space: &Space,
    verified: &crate::office_update::Verified,
    stop: tokio_util::sync::CancellationToken,
    cdp: &Cdp,
) -> (
    henia_protocol::SpaceRuntimeUpdateState,
    Option<henia_protocol::SpaceRuntimeUpdateCode>,
    Option<String>,
) {
    use henia_protocol::{SpaceRuntimeUpdateCode as Code, SpaceRuntimeUpdateState as State};
    match crate::office_update::remote_job(shared, &space.id) {
        Ok(Some(old)) => {
            if !cancel_update(shared, space, cdp, &old).await {
                return (State::Error, Some(Code::CleanupRequired), None);
            }
        }
        Ok(None) => {}
        Err(_) => return (State::Error, Some(Code::Identity), None),
    }
    if stop.is_cancelled() {
        return (State::Error, Some(Code::Cancelled), None);
    }
    let Some(id) = shared.office_updates.get(&space.id).operation_id else {
        return (State::Error, Some(Code::Other), None);
    };
    let mut probe = shared
        .diagnostics
        .step("office_update", "remote_probe", Some(&id));
    let probed = update_action(cdp, space, json!({"kind":"probe","id":id})).await;
    probe.result(&probed);
    let page = match probed {
        Ok(value) => value["page"]
            .as_str()
            .filter(|s| s.len() == 32 && s.bytes().all(|c| c.is_ascii_hexdigit()))
            .map(str::to_owned),
        Err(_) => None,
    };
    let Some(page) = page else {
        return (State::Error, Some(Code::Network), None);
    };
    let mut job = crate::office_update::RemoteJob {
        id: id.clone(),
        page,
        project: None,
    };
    if crate::office_update::remember_remote(shared, &space.id, job.clone()).is_err() {
        return (State::Error, Some(Code::CleanupRequired), None);
    }
    let origin = browser::origin(&space.url).expect("validated Office origin");
    let mut program_span = shared
        .diagnostics
        .step("office_update", "remote_program", Some(&id));
    let program = update_program(verified, &id, &origin);
    program_span.bytes = Some(program.len() as u64);
    program_span.finish("ok");
    let mut remote_start = shared
        .diagnostics
        .step("office_update", "remote_start", Some(&id));
    let started = update_action(
        cdp,
        space,
        json!({"kind":"start","id":id,"page":job.page,"program":program}),
    )
    .await;
    remote_start.result(&started);
    if started.as_ref().is_err() || started.as_ref().is_ok_and(|v| v["started"] != true) {
        let cleaned = cancel_update(shared, space, cdp, &job).await;
        return (
            State::Error,
            Some(if cleaned {
                Code::Network
            } else {
                Code::CleanupRequired
            }),
            None,
        );
    }
    let mut last_diagnostic = Value::Null;
    let outcome = loop {
        tokio::select! {
            _=stop.cancelled()=>break Err(Code::Cancelled),
            _=tokio::time::sleep(std::time::Duration::from_millis(250))=>{},
        }
        let value = match update_action(cdp, space, json!({"kind":"poll","id":id})).await {
            Ok(value) => value,
            Err(_) => break Err(Code::Network),
        };
        if value["diagnostic"].is_object() && value["diagnostic"] != last_diagnostic {
            diagnostic_value(
                &shared.diagnostics,
                "office_update",
                &id,
                &value["diagnostic"],
            );
            last_diagnostic = value["diagnostic"].clone();
        }
        if let Some(project) = value["project"].as_str() {
            job.project = Some(project.into());
            if crate::office_update::remember_remote(shared, &space.id, job.clone()).is_err() {
                break Err(Code::Identity);
            }
        }
        if value["done"] == true {
            let mut result = shared
                .diagnostics
                .step("office_update", "remote_result", Some(&id));
            result.finish(match value["error"].as_str() {
                Some(error) => crate::diagnostics::known_code(error).unwrap_or("other"),
                None if matches!(value["state"].as_str(), Some("staged" | "current")) => "ok",
                None => "remote_error",
            });
            if value["cleaned"] != true {
                break Err(Code::CleanupRequired);
            }
            if crate::office_update::forget_remote(shared, &space.id, &id).is_err() {
                break Err(Code::CleanupRequired);
            }
            break match value["state"].as_str() {
                Some("staged") => Ok(false),
                Some("current") => Ok(true),
                _ => Err(match value["error"].as_str() {
                    Some("config_missing") => Code::ConfigMissing,
                    Some("stage_capacity") => Code::CleanupRequired,
                    Some("download_cache_full") => Code::Busy,
                    Some("candidate_rejected") => Code::Readiness,
                    Some("incompatible_old_core" | "incompatible_schema_policy") => {
                        Code::Compatibility
                    }
                    Some(
                        "pending_downgrade"
                        | "pending_manifest_changed"
                        | "pending_stage_changed"
                        | "download_identity_changed",
                    ) => Code::Identity,
                    Some("invalid_archive" | "asset_mismatch" | "member_mismatch") => {
                        Code::Signature
                    }
                    _ => Code::Download,
                }),
            };
        }
    };
    match outcome {
        Ok(true) => {
            let version = running_version(shared, space, cdp).await;
            if version.as_deref() == Some(verified.version()) {
                (State::Current, None, version)
            } else {
                (State::Deferred, Some(Code::Readiness), version)
            }
        }
        Ok(false) => {
            let version = running_version(shared, space, cdp).await;
            if version.as_deref() == Some(verified.version()) {
                return (State::Current, None, version);
            }
            let token = shared.secrets.get(&key(&space.id));
            let running = if let (Some(url), Some(token)) = (&space.runtime_url, token) {
                tokio::time::timeout(
                    std::time::Duration::from_secs(3),
                    runtime_status(cdp, space, url, &token),
                )
                .await
                .ok()
                .and_then(Result::ok)
                .flatten()
                .is_some_and(|v| v["running"] == true)
            } else {
                false
            };
            (
                if running {
                    State::Deferred
                } else {
                    State::Staged
                },
                running.then_some(Code::LegacyRunning),
                None,
            )
        }
        Err(code) => {
            let cleaned = cancel_update(shared, space, cdp, &job).await;
            (
                State::Error,
                Some(if cleaned { code } else { Code::CleanupRequired }),
                None,
            )
        }
    }
}

/// Replaces the module with the prepared update by itself once nobody works in the space.
/// Channels open during the restart wait for it and connect to the new module.
pub(crate) async fn apply_update(
    shared: &Arc<Shared>,
    space: &Space,
) -> (
    henia_protocol::SpaceRuntimeUpdateState,
    Option<henia_protocol::SpaceRuntimeUpdateCode>,
    Option<String>,
) {
    use henia_protocol::{SpaceRuntimeUpdateCode as Code, SpaceRuntimeUpdateState as State};
    let Ok(cdp) = shared.spaces.cdp(&space.id).await else {
        return (State::Error, Some(Code::Network), None);
    };
    let error = match automatic_connection(shared, &cdp, space, Restart::Idle).await {
        Ok((_, _, Some(version))) => {
            crate::office_update::tidy_later(shared, &space.id);
            return (State::Updated, None, Some(version));
        }
        Ok(_) => String::new(),
        Err(error) => error,
    };
    let version = running_version(shared, space, &cdp).await;
    if version.as_deref() == Some(env!("CARGO_PKG_VERSION")) {
        return (State::Updated, None, version);
    }
    let reason = error
        .rsplit_once('(')
        .and_then(|(_, rest)| rest.split_once(')'))
        .map(|(code, _)| code.to_ascii_lowercase())
        .unwrap_or_default();
    shared
        .diagnostics
        .step(
            "office_update",
            "result",
            shared.office_updates.get(&space.id).operation_id.as_deref(),
        )
        .finish(crate::diagnostics::known_code(&reason).unwrap_or("other"));
    let code = refusal(&reason);
    (State::Deferred, Some(code), version)
}

/// What the server said when the prepared module did not take over.
fn refusal(reason: &str) -> henia_protocol::SpaceRuntimeUpdateCode {
    use henia_protocol::SpaceRuntimeUpdateCode as Code;
    match reason {
        "module_busy" => Code::Busy,
        "stage_capacity" => Code::CleanupRequired,
        "ambiguous" | "deferred_legacy" | "listener_ambiguous" | "stop_failed" => Code::Ambiguous,
        "incompatible_old_core" | "incompatible_schema_policy" => Code::Compatibility,
        _ => Code::Readiness,
    }
}

/// A project Henia made on the platform for its own terminal.
pub(crate) fn own_project(name: &str) -> bool {
    ["henia-office-service-", "henia-connect-", "henia-update-"]
        .iter()
        .find_map(|prefix| name.strip_prefix(prefix))
        .is_some_and(|id| {
            id.len() == 32 && id.bytes().all(|c| matches!(c, b'0'..=b'9' | b'a'..=b'f'))
        })
}

/// Has the leftover connection projects removed. The one the module runs in stays, so there
/// is something to do only when there are more. `true`: nothing is left to come back for.
pub(crate) async fn tidy(shared: &Arc<Shared>, id: &str) -> bool {
    let Ok(space) = spaces::profile(&shared.store, id) else {
        return true;
    };
    if space.adapter != "web_platform" || space.runtime_url.is_none() {
        return true;
    }
    // A closed space is left alone; opening it checks again.
    let Some(cdp) = shared.spaces.existing_cdp(id).await else {
        return true;
    };
    let leftovers = || async {
        let projects = shared.spaces.get(&space, "/api/projects").await.ok()?;
        let own = |p: &&Value| p["name"].as_str().is_some_and(own_project);
        Some(projects.as_array()?.iter().filter(own).count() > 1)
    };
    match leftovers().await {
        Some(true) => {}
        Some(false) => return true,
        None => return false,
    }
    // An update being prepared has a project of its own, and a module that does not answer
    // is not started from here.
    if !matches!(crate::office_update::remote_job(shared, id), Ok(None))
        || running_version(shared, &space, &cdp).await.is_none()
    {
        return false;
    }
    automatic_connection(shared, &cdp, &space, Restart::No)
        .await
        .is_ok()
        && leftovers().await == Some(false)
}

fn open_script(connection_id: &str, url: &str, token: &str, opening: &str) -> String {
    // Match office_server.py's four sockets per runtime; never evict another client.
    format!(
        r#"const cid={};
if(window.__heniaCoreOpening?.get(cid)!=={})throw Error('The workspace channel was closed.');
const sockets=window.__heniaCoreSockets??=new Map();
const existing=sockets.get(cid);
if(existing){{if(existing.ws.readyState===1)return true;if(existing.ws.readyState===0){{await existing.ready;return true;}}throw Error('The workspace channel is closing.');}}
if(sockets.size>=4)throw Error('Too many runtime connections.');
const address={};const url=new URL(address);url.protocol=url.protocol==='https:'?'wss:':'ws:';url.pathname=(url.pathname.endsWith('/')?url.pathname.slice(0,-1):url.pathname)+'/core';
url.search='';if(window.__heniaCoreTraceQuery?.get(address)===true)url.searchParams.set('trace',cid);
const ws=new WebSocket(url,['henia-office',{}]);
const diagnosticStarted=performance.now();
const note=(stage,code,close_code)=>{{try{{window.__heniaCoreEvent(JSON.stringify({{diagnostic:{{stage,code,close_code,elapsed_ms:Math.floor(performance.now()-diagnosticStarted)}},connection_id:cid}}));}}catch{{}}}};
note('websocket','running');
const entry={{ws,ready:null}};sockets.set(cid,entry);
const current=()=>sockets.get(cid)===entry;
ws.onmessage=e=>{{if(!current())return;if(new Blob([e.data]).size>50331648){{ws.close(1009);return;}}window.__heniaCoreEvent(JSON.stringify({{connection_id:cid,data:e.data}}));}};
entry.ready=new Promise((resolve,reject)=>{{
const fail=message=>{{clearTimeout(timer);ws.close();reject(Error(message));}};
const timer=setTimeout(()=>{{note('websocket','ws_timeout');fail('The workspace runtime did not connect.');}},10000);
ws.onopen=()=>{{note('websocket','ok');clearTimeout(timer);resolve();}};
ws.onerror=()=>{{note('websocket','ws_error');fail('The workspace runtime connection failed.');}};
ws.onclose=e=>{{note('websocket_close','ws_closed',e.code);clearTimeout(timer);if(current()){{sockets.delete(cid);window.__heniaCoreEvent(JSON.stringify({{connection_id:cid,code:e.code}}));}}reject(Error('The workspace runtime connection closed.'));}};
}});
await entry.ready;return true;"#,
        json!(connection_id),
        json!(opening),
        json!(url),
        json!(format!("auth.{token}"))
    )
}

fn close_script(connection_id: &str) -> String {
    format!(
        "const cid={};window.__heniaCoreOpening?.delete(cid);const entry=window.__heniaCoreSockets?.get(cid);if(entry){{entry.ws.close();for(let i=0;i<40&&entry.ws.readyState!==3;i++)await new Promise(r=>setTimeout(r,25));if(entry.ws.readyState!==3)throw Error('The workspace channel is still closing.');}}return true;",
        json!(connection_id)
    )
}

fn send_script(connection_id: &str, data: &str) -> String {
    format!("const ws=window.__heniaCoreSockets?.get({})?.ws;if(ws?.readyState!==1)throw Error('Reconnect the workspace runtime.');ws.send({});return true;", json!(connection_id), json!(data))
}

/// Largest text the editor sends: the bridge allows 96 KiB, CRLF files grow a little.
const EDITOR_DATA_MAX: usize = 128 * 1024;

/// Validates a manual edit and builds the bridge request. The file text is only moved,
/// never formatted into an error or a log line.
fn editor_request(
    space: &Space,
    project_path: &str,
    action: &str,
    path: &str,
    data: Option<&str>,
    expected_hash: Option<&str>,
    create: bool,
) -> Result<Value, String> {
    if !matches!(
        space.adapter.as_str(),
        "web_platform" | crate::ssh_space::ADAPTER
    ) {
        return Err("Manual file editing needs an Office web workspace.".into());
    }
    if !space.projects.iter().any(|p| p.path == project_path)
        || path.len() > 4096
        || path.starts_with('/')
        || path.contains(['\\', ':', '\0'])
        || path.split('/').any(|p| p == "..")
    {
        return Err("Choose a document inside an authorized workspace project.".into());
    }
    let path = if path.is_empty() { "." } else { path };
    let mut request = json!({"op":format!("editor_{action}"),"project":project_path,"path":path});
    match action {
        "list" | "read" | "mkdir" => {
            if data.is_some() || expected_hash.is_some() {
                return Err("This file action takes no text.".into());
            }
        }
        "write" => {
            let data = data.ok_or("The file text is missing.")?;
            if data.len() > EDITOR_DATA_MAX {
                return Err("The file is too large to edit here.".into());
            }
            if !create
                && !expected_hash
                    .is_some_and(|h| h.len() == 64 && h.bytes().all(|c| c.is_ascii_hexdigit()))
            {
                return Err("Read the file again before saving it.".into());
            }
            request["data"] = json!(data);
            request["create"] = json!(create);
            if let Some(hash) = expected_hash {
                request["expected_hash"] = json!(hash);
            }
        }
        _ => return Err("Unknown file action.".into()),
    }
    Ok(request)
}

fn editor_script(url: &str, token: &str, request: &Value) -> String {
    format!(
        r#"try{{const r=await fetch({},{{method:'POST',headers:{{Authorization:{},'Content-Type':'application/json'}},body:JSON.stringify({})}});const v=await r.json().catch(()=>({{}}));if(!r.ok)return {{error:v.error==='unknown operation'?'Update the Office Python bridge to edit files. The Office core binary does not need an upgrade.':String(v.error||'The workspace file request failed.')}};if(v.result?.scope!==2)return {{error:'Update the Office Python bridge to edit files. The Office core binary does not need an upgrade.'}};return v.result;}}catch{{return {{error:'The workspace file request failed.'}};}}"#,
        json!(format!("{}/rpc", url.trim_end_matches('/'))),
        json!(format!("Bearer {token}")),
        request
    )
}

pub(super) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    let store = &shared.store;
    let spaces = &shared.spaces;
    match command {
        Command::SpaceFiles {
            space_id,
            project_path,
            path,
            read,
        } => {
            let space = spaces::profile(store, &space_id)?;
            if !space.projects.iter().any(|p| p.path == project_path)
                || path.len() > 4096
                || path.starts_with('/')
                || path.contains(['\\', ':', '\0'])
                || path
                    .split('/')
                    .any(|p| p == ".." || (p.starts_with('.') && p != "."))
            {
                return Err(
                    "Choose a public document inside an authorized workspace project.".into(),
                );
            }
            if space.adapter == crate::ssh_space::ADAPTER {
                let request = json!({"op":if read {"read_file"} else {"list_files"},"project":project_path,"path":if path.is_empty() {"."} else {&path}});
                let data = crate::ssh_space::rpc(shared, &space, &request).await?;
                return Ok(ResponseData::SpaceFiles {
                    data: data.to_string(),
                });
            }
            let url = space
                .runtime_url
                .as_deref()
                .ok_or("Connect the workspace runtime first.")?;
            let token = shared
                .secrets
                .get(&key(&space.id))
                .ok_or("Enter the workspace connection key again.")?;
            let cdp = spaces.cdp(&space_id).await?;
            let request = json!({"op":if read {"read_file"} else {"list_files"},"project":project_path,"path":if path.is_empty() {"."} else {&path}});
            let probe = json!({"op":"list_files","project":project_path,"path":"."});
            let script = format!(
                r#"const rpc=async body=>{{const r=await fetch({},{{method:'POST',headers:{{Authorization:{},'Content-Type':'application/json'}},body:JSON.stringify(body)}});const v=await r.json();if(!r.ok)throw Error(v.error||'Workspace file request failed.');if(v.result?.scope!==1)throw Error('Update the Office Python bridge for protected document access. The Office core binary does not need an upgrade.');return v.result;}};{}return await rpc({});"#,
                json!(format!("{}/rpc", url.trim_end_matches('/'))),
                json!(format!("Bearer {token}")),
                if read {
                    format!("await rpc({probe});")
                } else {
                    String::new()
                },
                request
            );
            let data = in_space(&cdp, &space, &script).await?;
            Ok(ResponseData::SpaceFiles {
                data: data.to_string(),
            })
        }
        Command::SpaceEdit {
            space_id,
            project_path,
            action,
            path,
            data,
            expected_hash,
            create,
        } => {
            let space = spaces::profile(store, &space_id)?;
            let request = editor_request(
                &space,
                &project_path,
                &action,
                &path,
                data.as_deref(),
                expected_hash.as_deref(),
                create,
            )?;
            if space.adapter == crate::ssh_space::ADAPTER {
                let data = crate::ssh_space::rpc(shared, &space, &request).await?;
                return Ok(ResponseData::SpaceFiles {
                    data: data.to_string(),
                });
            }
            let url = space
                .runtime_url
                .as_deref()
                .ok_or("Connect the workspace runtime first.")?;
            let token = shared
                .secrets
                .get(&key(&space.id))
                .ok_or("Enter the workspace connection key again.")?;
            let cdp = spaces.cdp(&space_id).await?;
            let script = editor_script(url, &token, &request);
            let result = in_space(&cdp, &space, &script).await?;
            // The reply may hold file text: only the page-side error string is ever reported.
            if let Some(error) = result["error"].as_str() {
                return Err(error.chars().take(300).collect());
            }
            Ok(ResponseData::SpaceFiles {
                data: result.to_string(),
            })
        }
        Command::ConnectSpaceRuntime {
            space_id,
            mut url,
            mut token,
            restart,
        } => {
            let mut space = spaces::profile(store, &space_id)?;
            let automatic = url.is_empty() && token.is_empty();
            let mut updated = None;
            if automatic {
                if space.adapter != "web_platform" {
                    return Err("This adapter requires a manual runtime connection.".into());
                }
                let cdp = spaces.open(shared, &space).await?;
                (url, token, updated) = automatic_connection(
                    shared,
                    &cdp,
                    &space,
                    if restart { Restart::Force } else { Restart::No },
                )
                .await?;
            }
            let url = spaces::site_url(&url)?;
            let token: String = token.chars().filter(|c| !c.is_whitespace()).collect();
            if !(40..=128).contains(&token.len())
                || !token
                    .bytes()
                    .all(|c| c.is_ascii_alphanumeric() || c == b'-' || c == b'_')
            {
                return Err("The connection key must contain 40 to 128 letters, digits, '-' or '_'. Copy only the key, without the terminal command or shell prompt.".into());
            }
            let cdp = spaces.open(shared, &space).await?;
            let mut status = runtime_status(&cdp, &space, &url, &token).await?;
            if status.is_none()
                && !automatic
                && space.adapter == "web_platform"
                && space.runtime_url.as_deref() == Some(&url)
                && shared.secrets.get(&key(&space.id)).as_deref() == Some(&token)
            {
                let (recovered_url, recovered_token, recovered_update) =
                    automatic_connection(shared, &cdp, &space, Restart::No).await?;
                updated = recovered_update;
                if spaces::site_url(&recovered_url)? != url || recovered_token != token {
                    return Err("The Office connection identity changed. Use automatic connection explicitly to review the new connection.".into());
                }
                status = runtime_status(&cdp, &space, &url, &token).await?;
            }
            let status = status.ok_or("The Office bridge is unavailable. Check its service and published port, then retry.")?;
            if status["running"].as_bool() != Some(true) {
                return Err("Start the workspace runtime before connecting it.".into());
            }
            sync_policy(&cdp, &space, &url, &token).await?;
            space.runtime_url = Some(url);
            space.connected = true;
            if let Some(engines) = status["engines"].as_array() {
                space.engines = engines
                    .iter()
                    .filter_map(|e| {
                        Some(SpaceEngine {
                            id: e["name"].as_str()?.into(),
                            name: e["name"].as_str()?.into(),
                            executable: e["path"].as_str()?.into(),
                            version: e["version"].as_str().map(str::to_string),
                            protocol: e["kind"].as_str().map(str::to_string),
                        })
                    })
                    .collect();
            }
            if space.adapter == "browser_runtime" {
                space.projects =
                    serde_json::from_value::<Vec<SpaceProject>>(status["projects"].clone())
                        .map_err(|_| "The runtime returned an invalid project list.")?;
            } else if let Some(root) = status["root"].as_str() {
                for project in &mut space.projects {
                    project.path = status["projects"]
                        .as_array()
                        .and_then(|projects| {
                            projects
                                .iter()
                                .find(|p| p["name"].as_str() == Some(&project.name))
                        })
                        .and_then(|p| p["path"].as_str())
                        .map(str::to_string)
                        .unwrap_or_else(|| format!("{root}/projects/{}", project.name));
                }
            }
            shared.secrets.set(&key(&space.id), Some(&token))?;
            let mut all = spaces::profiles(store)?;
            all.retain(|s| s.id != space.id);
            all.push(space.clone());
            store.set_json_setting("execution_spaces", &all)?;
            if let Some(version) = updated {
                if running_version(shared, &space, &cdp).await.as_deref() == Some(&version) {
                    crate::office_update::mark_updated(shared, &space.id, &version);
                }
            }
            crate::office_update::start_on_open(shared, &space.id);
            crate::office_update::tidy_later(shared, &space.id);
            Ok(ResponseData::Space { space })
        }
        Command::OpenSpaceRuntime {
            space_id,
            connection_id,
        } => {
            let mut total = shared
                .diagnostics
                .step("office_runtime", "open", Some(&connection_id));
            if !valid_connection(&connection_id) {
                return Err("Invalid workspace connection id.".into());
            }
            let mut profile =
                shared
                    .diagnostics
                    .step("office_runtime", "profile", Some(&connection_id));
            let found = spaces::profile(store, &space_id);
            profile.result(&found);
            let space = found?;
            if space.adapter == crate::ssh_space::ADAPTER {
                let opened = crate::ssh_space::open(shared, &space, &connection_id).await;
                total.result(&opened);
                return opened.map(|()| ResponseData::Ok);
            }
            let mut credentials =
                shared
                    .diagnostics
                    .step("office_runtime", "credentials", Some(&connection_id));
            let url = space
                .runtime_url
                .as_deref()
                .ok_or("Connect the workspace runtime first.")
                .inspect_err(|_| credentials.finish("config_missing"))?;
            let token = shared
                .secrets
                .get(&key(&space.id))
                .ok_or("Enter the workspace connection key again.")
                .inspect_err(|_| credentials.finish("credential_missing"))?;
            credentials.finish("ok");
            let mut browser =
                shared
                    .diagnostics
                    .step("office_runtime", "browser_open", Some(&connection_id));
            let opened_browser = spaces.open(shared, &space).await;
            browser.result(&opened_browser);
            let cdp = opened_browser?;
            // The module may be restarting into its update: wait for it instead of failing.
            drop(shared.office_updates.starting(&space.id).lock().await);
            let version = running_version(shared, &space, &cdp)
                .await
                .ok_or("Unable to determine Office server compatibility. Retry the connection.")?;
            match paged_history_version(&version) {
                Some(true) => {},
                Some(false) => return Err("office_history_update_required: Update the Office server module to 0.1.35 or newer for paged chat history. A desktop update alone does not activate the server module.".into()),
                None => return Err("Unable to determine Office server compatibility. Retry the connection.".into()),
            }
            let mut policy =
                shared
                    .diagnostics
                    .step("office_runtime", "policy", Some(&connection_id));
            let saved = sync_policy_logged(&cdp, &space, url, &token, Some(&connection_id)).await;
            policy.result(&saved);
            saved?;
            let mut tracking =
                shared
                    .diagnostics
                    .step("office_runtime", "track", Some(&connection_id));
            let tracked = spaces.track_runtime(&space_id, &connection_id).await;
            tracking.result(&tracked);
            tracked?;
            let opening = uuid::Uuid::new_v4().to_string();
            let begin = format!(
                "(()=>{{(window.__heniaCoreOpening??=new Map()).set({},{});return true;}})()",
                json!(connection_id),
                json!(opening)
            );
            let opened = async {
                let mut prepare =
                    shared
                        .diagnostics
                        .step("office_runtime", "cdp_prepare", Some(&connection_id));
                let prepared = cdp.eval(&begin).await;
                prepare.result(&prepared);
                prepared?;
                let mut socket = shared.diagnostics.step(
                    "office_runtime",
                    "cdp_websocket",
                    Some(&connection_id),
                );
                let result = in_space(
                    &cdp,
                    &space,
                    &open_script(&connection_id, url, &token, &opening),
                )
                .await;
                socket.result(&result);
                result
            }
            .await;
            let opened = if opened.is_ok()
                && !{
                    let mut active = shared.diagnostics.step(
                        "office_runtime",
                        "active_check",
                        Some(&connection_id),
                    );
                    let active_now = spaces.runtime_active(&space_id, &connection_id, &cdp).await;
                    active.finish(if active_now { "ok" } else { "channel_changed" });
                    active_now
                } {
                Err("The workspace connection changed while opening its runtime. Reconnect.".into())
            } else {
                opened
            };
            if let Err(error) = opened {
                total.finish(crate::diagnostics::error_code(&error));
                let mut cleanup = shared.diagnostics.step(
                    "office_runtime",
                    "close_failed_open",
                    Some(&connection_id),
                );
                let cleanup_result = in_space(&cdp, &space, &close_script(&connection_id)).await;
                spaces.untrack_runtime(&space_id, &connection_id).await;
                cleanup.result(&cleanup_result);
                return Err(error);
            }
            total.finish("ok");
            Ok(ResponseData::Ok)
        }
        Command::CloseSpaceRuntime {
            space_id,
            connection_id,
        } => {
            if !valid_connection(&connection_id) {
                return Err("Invalid workspace connection id.".into());
            }
            shared.servers.close_channel(&connection_id);
            // Closing must not reconnect a dead browser just to dispose its socket.
            tokio::time::timeout(std::time::Duration::from_secs(5), async {
                spaces
                    .close_runtime(shared, &space_id, &connection_id)
                    .await;
                if let Some(cdp) = spaces.existing_cdp(&space_id).await {
                    cdp.eval(&format!(
                        "(async()=>{{{}}})()",
                        close_script(&connection_id)
                    ))
                    .await?;
                }
                Ok::<_, String>(())
            })
            .await
            .map_err(|_| "Closing the workspace channel timed out.".to_string())??;
            Ok(ResponseData::Ok)
        }
        Command::SpaceCoreSend {
            space_id,
            connection_id,
            data,
        } => {
            let space = spaces::profile(store, &space_id)?;
            if !valid_connection(&connection_id) || data.len() > 48 << 20 {
                return Err("Invalid workspace message.".into());
            }
            serde_json::from_str::<henia_protocol::ClientMessage>(&data)
                .map_err(|_| "Invalid workspace protocol message.")?;
            if space.adapter == crate::ssh_space::ADAPTER {
                crate::ssh_space::send(shared, &connection_id, data).await?;
                return Ok(ResponseData::Ok);
            }
            let cdp = spaces.cdp(&space_id).await?;
            in_space(&cdp, &space, &send_script(&connection_id, &data)).await?;
            Ok(ResponseData::Ok)
        }
        _ => Err("Not a workspace runtime command.".into()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn only_projects_named_by_henia_count_as_its_own() {
        let id = "742fffc2fb00112233445566778899aa";
        for kind in ["office-service", "connect", "update"] {
            assert!(own_project(&format!("henia-{kind}-{id}")));
        }
        for name in ["henia-connect-", "henia-connect-mine", "henia", "workshop"] {
            assert!(!own_project(name));
        }
        assert!(!own_project(&format!("henia-connect-{id}0")));
        assert!(!own_project(&format!("my-henia-connect-{id}")));
    }

    use futures_util::FutureExt;

    /// Windows line ends made the command longer than the terminal takes (0.1.65).
    #[test]
    fn module_programs_are_short_whatever_the_checkout_did_to_their_lines() {
        let trust = json!({ "allowed_old_core_sha256": vec!["d".repeat(64); 32] }).to_string();
        for restart in [Restart::No, Restart::Idle, Restart::Force] {
            let program = bootstrap_program(&trust, restart).replace("\\r\\n", "\\n");
            let short = packed(&program);
            assert!(short.len() < 60_000, "{}", short.len());
            assert_eq!(packed(&program.replace("\\n", "\\r\\n")), short);
        }
    }

    fn office() -> Space {
        Space {
            id: "a".repeat(32),
            name: "Office".into(),
            adapter: "web_platform".into(),
            url: "https://office.example".into(),
            projects: vec![SpaceProject {
                id: "p".into(),
                name: "app".into(),
                repo: None,
                path: "/srv/app".into(),
            }],
            engines: vec![],
            connected: true,
            error: None,
            policy: Default::default(),
            runtime_url: None,
        }
    }

    #[test]
    fn editor_requests_stay_inside_the_authorized_project() {
        let space = office();
        let ok = |action, path, data, hash, create| {
            editor_request(&space, "/srv/app", action, path, data, hash, create)
        };
        let hash = "a".repeat(64);
        assert_eq!(ok("list", "", None, None, false).unwrap()["path"], ".");
        assert_eq!(
            ok("read", ".env", None, None, false).unwrap()["op"],
            "editor_read"
        );
        let write = ok("write", ".env", Some("K=v\n"), Some(&hash), false).unwrap();
        assert_eq!(
            (write["op"].as_str(), write["data"].as_str()),
            (Some("editor_write"), Some("K=v\n"))
        );
        assert!(ok("write", "new/.env", Some("K=v"), None, true).is_ok());
        for bad in ["../x", "a/../../x", "/etc/passwd", "a\\b", "C:/x", "a\0b"] {
            assert!(ok("read", bad, None, None, false).is_err(), "{bad}");
        }
        assert!(editor_request(&space, "/srv/other", "read", "a", None, None, false).is_err());
        assert!(ok("write", "a", Some("x"), None, false).is_err());
        assert!(ok("write", "a", Some("x"), Some("zz"), false).is_err());
        assert!(ok("write", "a", None, Some(&hash), false).is_err());
        assert!(ok("read", "a", Some("x"), None, false).is_err());
        assert!(ok("delete", "a", None, None, false).is_err());
        let big = "x".repeat(EDITOR_DATA_MAX + 1);
        assert!(ok("write", "a", Some(&big), Some(&hash), false).is_err());
        let mut local = office();
        local.adapter = "browser_runtime".into();
        assert!(editor_request(&local, "/srv/app", "list", "", None, None, false).is_err());
    }

    #[test]
    fn editor_script_reports_old_bridges_and_never_throws_file_text() {
        let request = json!({"op":"editor_write","data":"TOKEN=\"s3cret\"\n</script>"});
        let script = editor_script("https://x.example/", "k", &request);
        assert!(script.contains("https://x.example/rpc"));
        assert!(script.contains("unknown operation"));
        assert!(script.contains("scope!==2"));
        assert!(!script.contains("throw"));
    }

    #[tokio::test]
    async fn stale_open_is_rejected_but_an_explicit_reopen_of_the_same_id_works() {
        let data = tempfile::tempdir().unwrap();
        let Some(exe) = browser::find(data.path()) else {
            return;
        };
        if std::env::var_os("CI").is_some() {
            return;
        }
        let (_child, port, profile) =
            browser::launch(&exe, data.path(), "owned channel generation test", &[])
                .await
                .unwrap();
        let outcome = std::panic::AssertUnwindSafe(async {
            let socket = browser::page_socket(port).await.unwrap();
            let cdp = Cdp::connect(&socket, |_, _, _| {}).await.unwrap();
            // Execute the production scripts in real browser JavaScript. Only the
            // remote socket is controlled; no network service or credential is used.
            cdp.eval("(()=>{window.created=0;window.__heniaCoreOpening=new Map();window.__heniaCoreSockets=new Map();window.__heniaCoreEvent=()=>{};window.WebSocket=class{constructor(){window.created++;this.readyState=1;queueMicrotask(()=>this.onopen?.());}close(){this.readyState=2;setTimeout(()=>{this.readyState=3;this.onclose?.({code:1000});},25);}};return true;})()").await.unwrap();
            let cid = uuid::Uuid::new_v4().to_string();
            let evaluate = |body: String| { let cdp = cdp.clone(); async move { cdp.eval(&format!("(async()=>{{{body}}})()")).await } };
            cdp.eval(&format!("window.__heniaCoreOpening.set({},'old')", json!(cid))).await.unwrap();
            evaluate(close_script(&cid)).await.unwrap();
            assert!(evaluate(open_script(&cid, "http://localhost", "test-only", "old")).await.is_err());
            cdp.eval(&format!("window.__heniaCoreOpening.set({},'new')", json!(cid))).await.unwrap();
            evaluate(open_script(&cid, "http://localhost", "test-only", "new")).await.unwrap();
            assert_eq!(cdp.eval("window.created").await.unwrap(), json!(1));
            evaluate(close_script(&cid)).await.unwrap();
            cdp.eval(&format!("window.__heniaCoreOpening.set({},'reopened')", json!(cid))).await.unwrap();
            assert!(evaluate(open_script(&cid, "http://localhost", "test-only", "old")).await.is_err());
            evaluate(open_script(&cid, "http://localhost", "test-only", "reopened")).await.unwrap();
            assert_eq!(cdp.eval("window.created").await.unwrap(), json!(2));
        }).catch_unwind().await;
        browser::stop_profile(&profile).await;
        outcome.unwrap();
    }

    #[test]
    fn events_are_bounded_and_keep_the_connection_identity() {
        let id = "01234567-0123-0123-0123-012345678901";
        assert!(
            matches!(event(&json!({"connection_id":id,"data":"hello"}).to_string(),"space"),Some(Event::SpaceCoreMessage { connection_id,data,.. }) if connection_id==id&&data=="hello")
        );
        assert!(event(r#"{"connection_id":"../other","data":"x"}"#, "space").is_none());
        assert!(event(
            &json!({"connection_id":id,"code":u64::MAX}).to_string(),
            "space"
        )
        .is_none());
    }
}
