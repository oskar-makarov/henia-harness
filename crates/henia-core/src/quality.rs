//! The client's commands for the quality tools: the project's gate settings and verify
//! file, accepting a visual change, the app's log behind the badge, and the board.

use std::sync::Arc;

use henia_protocol::{BoardPostKind, Command, QualityView, ResponseData};

use crate::app::Shared;
use crate::{board, gate, visual};

pub(crate) async fn run(shared: &Arc<Shared>, command: Command) -> Result<ResponseData, String> {
    let store = &shared.store;
    match command {
        Command::GetQuality {
            project_path,
            session_id: None,
            ..
        } => Ok(ResponseData::Quality {
            quality: gate::view(store, &shared.data_dir, &project_path),
            evidence: None,
        }),
        Command::GetQuality {
            session_id: Some(session_id),
            seen,
            ..
        } => {
            let session = shared.session(&session_id)?;
            let project_path = session.info().project_path;
            let evidence = if let Some(at) = seen {
                session.result_seen(at);
                None
            } else {
                let owner = shared.clone();
                let (project, id) = (project_path.clone(), session_id);
                let found = tokio::task::spawn_blocking(move || {
                    crate::evidence::live(&owner.store, &id, &project)
                })
                .await
                .map_err(|e| e.to_string())??;
                Some(found)
            };
            // Phones may ask this, also through a workspace: the project's folder and
            // commands are not part of the answer.
            Ok(ResponseData::Quality {
                quality: QualityView {
                    settings: gate::settings(store, &project_path),
                    commands: Vec::new(),
                    file_path: String::new(),
                    file_hash: None,
                    file_error: None,
                    trusted: false,
                    baselines: 0,
                },
                evidence,
            })
        }
        Command::SaveQuality {
            project_path,
            settings,
        } => {
            gate::save(store, &project_path, &settings)?;
            Ok(ResponseData::Quality {
                quality: gate::view(store, &shared.data_dir, &project_path),
                evidence: None,
            })
        }
        Command::TrustVerifyFile {
            project_path,
            trusted,
            hash,
        } => {
            gate::trust(store, &project_path, trusted, hash.as_deref())?;
            Ok(ResponseData::Quality {
                quality: gate::view(store, &shared.data_dir, &project_path),
                evidence: None,
            })
        }
        Command::AcceptVisual {
            project_path,
            run_id,
            keys,
        } => {
            let settings = gate::settings(store, &project_path);
            let vstore =
                visual::Store::of(&shared.data_dir, &project_path, settings.baselines_in_repo);
            let keys = vstore.accept(&run_id, &keys)?;
            Ok(ResponseData::VisualAccepted { keys })
        }
        Command::GetAppLogs {
            session_id,
            mark_seen,
        } => {
            let eyes = &shared.eyes;
            // Only the session that opened the app sees its log.
            if eyes.owner().as_deref() != Some(session_id.as_str()) {
                return Ok(ResponseData::AppLogs {
                    entries: Vec::new(),
                    url: None,
                });
            }
            let filter = crate::app_logs::Filter {
                errors_only: false,
                kind: None,
                since: crate::app_logs::Since::All,
                url: None,
                limit: 100,
            };
            let (entries, _) = eyes.logs.read(&filter);
            if mark_seen {
                eyes.logs.mark_seen();
            }
            let entries = shared
                .vault
                .scrubber()
                .scrub_json(&entries)
                .unwrap_or(entries);
            Ok(ResponseData::AppLogs {
                entries,
                url: eyes.logs.url(),
            })
        }
        Command::GetBoard { project_path } => Ok(ResponseData::Board {
            board: board::view(shared, &project_path),
        }),
        Command::ReleaseBoardClaim {
            project_path,
            claim_id,
        } => {
            let holder = board::view(shared, &project_path)
                .claims
                .into_iter()
                .find(|c| c.id == claim_id);
            if let Some(claim) = holder {
                board::release(shared, &project_path, None, Some(&claim_id), &[]);
                let _ = board::post(
                    shared,
                    &project_path,
                    &board::Author {
                        session_id: String::new(),
                        title: String::new(),
                    },
                    BoardPostKind::System,
                    &format!(
                        "The user released the claim of \"{}\" on {}.",
                        claim.session_title,
                        claim.paths.join(", ")
                    ),
                    claim.paths,
                );
            }
            Ok(ResponseData::Board {
                board: board::view(shared, &project_path),
            })
        }
        _ => Err("Not a quality command.".into()),
    }
}
