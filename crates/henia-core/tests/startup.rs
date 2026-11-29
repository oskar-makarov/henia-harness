//! Opening the core tells each stage as it begins, in order, for the splash screen.

use std::sync::Mutex;

use henia_core::data::DataDir;
use henia_core::{App, Starting};

#[tokio::test]
async fn opening_reports_each_stage_once_in_order() {
    let data = tempfile::tempdir().unwrap();
    let seen = Mutex::new(Vec::new());
    App::open_with(
        &DataDir {
            path: data.path().to_path_buf(),
            portable: true,
        },
        &|stage| seen.lock().unwrap().push(stage),
    )
    .unwrap();
    assert_eq!(
        seen.into_inner().unwrap(),
        vec![Starting::Database, Starting::Sessions, Starting::Services]
    );
}
