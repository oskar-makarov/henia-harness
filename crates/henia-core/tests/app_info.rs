//! The app info command: versions, the data folder, portable mode and agent programs.

use henia_core::data::DataDir;
use henia_core::App;
use henia_protocol::{Command, ResponseData, PROTOCOL_VERSION};

#[tokio::test]
async fn app_info_tells_versions_data_path_and_found_agents() {
    let data = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: data.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let ResponseData::AppInfo { info } = app.handle(Command::GetAppInfo).await.unwrap() else {
        panic!()
    };
    assert_eq!(info.core_version, env!("CARGO_PKG_VERSION"));
    assert_eq!(info.protocol_version, PROTOCOL_VERSION);
    assert_eq!(info.data_path, data.path().display().to_string());
    assert!(info.portable);
    assert_eq!(info.os, std::env::consts::OS);
    // Only programs actually found are listed, each with where it is.
    assert!(info.harnesses.iter().all(|h| h.executable.is_some()));
}
