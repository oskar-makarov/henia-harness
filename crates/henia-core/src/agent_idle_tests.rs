use super::*;
use henia_protocol::{Command as CoreCommand, QueuedInput, ResponseData};

async fn fixture() -> (Arc<Session>, Arc<AgentLink>, tempfile::TempDir) {
    let dir = tempfile::tempdir().unwrap();
    let app = crate::App::open(&crate::data::DataDir {
        path: dir.path().into(),
        portable: true,
    })
    .unwrap();
    let ResponseData::Session { session: snapshot } = app
        .handle(CoreCommand::CreateSession {
            group_id: None,
            parent_id: None,
            target: None,
            project_path: dir.path().display().to_string(),
            agent_id: None,
        })
        .await
        .unwrap()
    else {
        panic!("session")
    };
    let session = app.shared().session(&snapshot.info.id).unwrap();
    #[cfg(windows)]
    let (program, args) = (
        PathBuf::from("cmd.exe"),
        vec![
            "/C".into(),
            r"%SystemRoot%\System32\PING.EXE -n 120 127.0.0.1 >NUL".into(),
        ],
    );
    #[cfg(not(windows))]
    let (program, args) = (PathBuf::from("/bin/sleep"), vec!["120".into()]);
    let (conn, _) = Connection::spawn(
        &crate::agents::Launch {
            name: "idle-test-only".into(),
            program,
            args,
            env: vec![],
        },
        dir.path(),
        henia_protocol::ProcessKind::Agent,
    )
    .unwrap();
    let link = Arc::new(AgentLink {
        sandbox: None,
        conn,
        acp_session: "idle-test".into(),
        v2: Default::default(),
        generation: AtomicU64::new(1),
        idle_cancel: Mutex::new(CancellationToken::new()),
        legacy: HashMap::new(),
        terminals: Mutex::default(),
        cost_usd: Mutex::default(),
        resumed: false,
        grants: Mutex::default(),
    });
    lock(&session.data).agent = Some(link.clone());
    lock(&session.data).info.state = SessionState::Done;
    (session, link, dir)
}

#[tokio::test]
async fn resource_policy_root_startup_is_admitted_before_any_spawn_and_is_cancellable() {
    let (session, link, _dir) = fixture().await;
    session.drop_agent(&link).await;
    let name = format!("resource-denied-{}", session.id);
    session
        .shared
        .store
        .set_json_setting(
            "custom_agents",
            &vec![henia_protocol::CustomAgent {
                id: "resource-denied".into(),
                name: name.clone(),
                command: "cmd.exe".into(),
                args: vec!["/C".into(), "exit".into()],
            }],
        )
        .unwrap();
    {
        let mut data = lock(&session.data);
        data.info.engine.kind = henia_protocol::EngineKind::Agent;
        data.info.engine.agent_id = Some("resource-denied".into());
    }
    session
        .shared
        .pool
        .simulate(crate::resource::tests::load(4, 0, 10.0, 2));
    let cancel = CancellationToken::new();
    lock(&session.data).cancel = Some(cancel.clone());
    let running = tokio::spawn({
        let session = session.clone();
        async move { session.connect_agent().await }
    });
    tokio::time::timeout(Duration::from_secs(2), async {
        while session
            .shared
            .pool
            .lanes()
            .iter()
            .all(|l| l.waiting.is_empty())
        {
            tokio::task::yield_now().await;
        }
    })
    .await
    .unwrap();
    let spawned = crate::process::list().iter().any(|p| p.label == name);
    cancel.cancel();
    assert!(running.await.unwrap().is_err());
    assert!(!spawned);
    assert_eq!(session.shared.pool.snapshot().reserved_memory_bytes, 0);
    assert!(session
        .shared
        .pool
        .lanes()
        .iter()
        .all(|l| l.waiting.is_empty()));
}

#[tokio::test]
async fn resource_policy_connection_shutdown_releases_lease_before_reconnect() {
    let (session, link, _dir) = fixture().await;
    session
        .shared
        .pool
        .simulate(crate::resource::tests::load(8, 4096, 10.0, 4));
    let permit = session
        .shared
        .pool
        .acquire_resource(
            &session.id,
            crate::resource::Kind::Cli,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    permit.set_pid(link.conn.pid().unwrap());
    link.conn.resource_lease(permit);
    link.conn.resources_settled();
    assert_eq!(
        session.shared.pool.snapshot().reserved_memory_bytes,
        1024 * 1024 * 1024
    );
    link.conn.shutdown().await;
    assert_eq!(session.shared.pool.snapshot().reserved_memory_bytes, 0);
    let reconnect = session
        .shared
        .pool
        .acquire_resource(
            &session.id,
            crate::resource::Kind::Cli,
            &CancellationToken::new(),
        )
        .await
        .unwrap();
    drop(reconnect);
    assert_eq!(session.shared.pool.snapshot().reserved_memory_bytes, 0);
}

#[tokio::test]
async fn idle_cleanup_rechecks_busy_and_generation_after_waiting_for_connect_lock() {
    let (session, link, _dir) = fixture().await;
    let connect = session.connecting.lock().await;
    let task = tokio::spawn({
        let session = session.clone();
        let link = link.clone();
        async move { session.cleanup_idle_agent(&link, 1).await }
    });
    tokio::task::yield_now().await;
    // The same mutation send_input makes when accepting a new turn, while cleanup waits.
    lock(&session.data).cancel = Some(CancellationToken::new());
    link.generation.fetch_add(1, Ordering::Relaxed);
    drop(connect);
    let cleaned = task.await.unwrap();
    let untouched = !link.conn.closed.is_cancelled();
    link.conn.shutdown().await;
    assert!(!cleaned && untouched);
}

#[tokio::test]
async fn idle_cleanup_rejects_queue_stale_generation_and_waiting_states() {
    let (session, link, _dir) = fixture().await;
    link.generation.store(2, Ordering::Relaxed);
    assert!(!session.cleanup_idle_agent(&link, 1).await);
    lock(&session.data).queue.push_back(QueuedInput {
        queue_id: "q".into(),
        text: "next".into(),
        origin: None,
    });
    assert!(!session.cleanup_idle_agent(&link, 2).await);
    lock(&session.data).queue.clear();
    for state in [
        SessionState::Running,
        SessionState::WaitingForUser,
        SessionState::WaitingForLimit,
        SessionState::NeedsBalance,
    ] {
        lock(&session.data).info.state = state;
        assert!(!session.cleanup_idle_agent(&link, 2).await);
    }
    lock(&session.data).info.state = SessionState::Done;
    // Once eligible the same link is detached and shut down, without erasing native ids.
    let key = format!("acp_session:{}", session.id);
    session
        .shared
        .store
        .set_setting(&key, Some("native-kept"))
        .unwrap();
    assert!(session.cleanup_idle_agent(&link, 2).await);
    assert!(lock(&session.data).agent.is_none());
    assert!(link.conn.closed.is_cancelled());
    assert_eq!(
        session.shared.store.setting(&key).unwrap().as_deref(),
        Some("native-kept")
    );
}

#[tokio::test]
async fn idle_cleanup_leaves_live_terminals_and_replacement_links_alone() {
    let (session, link, _dir) = fixture().await;
    let terminal = Arc::new(Terminal {
        output: Mutex::default(),
        limit: 100,
        exit: Mutex::default(),
        exited: CancellationToken::new(),
        kill: CancellationToken::new(),
        app: None,
    });
    lock(&link.terminals).insert("user-server".into(), terminal.clone());
    assert!(!session.cleanup_idle_agent(&link, 1).await);
    terminal.exited.cancel();
    let (other, replacement, _other_dir) = fixture().await;
    lock(&session.data).agent = Some(replacement.clone());
    let cleaned = session.cleanup_idle_agent(&link, 1).await;
    let preserved = !replacement.conn.closed.is_cancelled();
    session.drop_agent(&link).await;
    other.drop_agent(&replacement).await;
    assert!(!cleaned && preserved);
}

#[tokio::test]
async fn a_resumed_conversation_is_charged_only_for_what_it_added() {
    let (session, link, _dir) = fixture().await;
    let usage = json!({ "inputTokens": 2, "outputTokens": 10, "cachedReadTokens": 900,
        "cachedWriteTokens": 88, "totalTokens": 1000 });
    let turn = |conversation: &str, resumed, total| {
        session.record_agent_turn(&usage, conversation, resumed, Some(total));
        session.shared.store.usage().unwrap().pop().unwrap()
    };
    // The agent names the cost of the whole conversation, also after it slept.
    assert_eq!(turn("one", false, 5.0).cost_usd, Some(5.0));
    assert_eq!(turn("one", false, 7.0).cost_usd, Some(2.0));
    let record = turn("one", true, 7.5);
    assert_eq!(record.cost_usd, Some(0.5));
    assert_eq!(
        (
            record.input_tokens,
            record.cached_tokens,
            record.cache_write_tokens
        ),
        (990, 900, 88)
    );
    // A budget in tokens leaves out what the agent read again from its cache.
    let budget = crate::budget::session_report(&session.shared, &session).unwrap();
    assert_eq!(budget.tokens, 300);
    // An agent that counts from zero again, and a new conversation.
    assert_eq!(turn("one", true, 0.25).cost_usd, Some(0.25));
    assert_eq!(turn("two", false, 9.0).cost_usd, Some(9.0));
    // Nothing is known of what an imported conversation cost before.
    assert_eq!(turn("imported", true, 40.0).cost_usd, None);
    assert_eq!(turn("imported", true, 41.0).cost_usd, Some(1.0));
    session.drop_agent(&link).await;
}
