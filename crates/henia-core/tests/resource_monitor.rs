use std::time::Duration;

use henia_core::{data::DataDir, App};
use henia_protocol::{Command, ResponseData, SystemLoad};

async fn snapshot(app: &App) -> SystemLoad {
    let ResponseData::Processes { system_load, .. } =
        app.handle(Command::ListProcesses).await.unwrap()
    else {
        panic!("expected process snapshot");
    };
    system_load.expect("resource monitor snapshot")
}

#[tokio::test]
async fn monitor_samples_without_ui_polling_and_stops_when_app_closes() {
    let dir = tempfile::tempdir().unwrap();
    let app = App::open(&DataDir {
        path: dir.path().to_path_buf(),
        portable: true,
    })
    .unwrap();
    let initial = snapshot(&app).await;
    assert!(initial.total_memory_bytes > 0);
    assert!(initial.available_memory_bytes <= initial.total_memory_bytes);
    tokio::time::sleep(Duration::from_secs(6)).await;
    let refreshed = snapshot(&app).await;
    assert!(refreshed.sampled_at > initial.sampled_at);
    app.close().await;
    let closed = snapshot(&app).await;
    tokio::time::sleep(Duration::from_secs(6)).await;
    assert_eq!(snapshot(&app).await.sampled_at, closed.sampled_at);
}
