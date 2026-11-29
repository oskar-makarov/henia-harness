use henia_core::store::Store;
use henia_protocol::{Event, Message, MessageOrigin, Role, SessionState};

fn message(origin: Option<MessageOrigin>) -> Message {
    Message {
        id: "m".into(),
        role: Role::User,
        text: "full report".into(),
        origin,
        reasoning: String::new(),
        tool_calls: vec![],
        tool_call_id: None,
        tool_result: None,
        is_error: false,
        trimmed: false,
    }
}

#[test]
fn pending_sources_survive_restart_and_delivered_cancelled_inputs_do_not_return() {
    let dir = tempfile::tempdir().unwrap();
    let db = dir.path().join("h.db");
    let origin = Some(MessageOrigin::ChildReport {
        child_session_id: "child".into(),
        title: "Build".into(),
        status: SessionState::Error,
    });
    {
        let store = Store::open(&db).unwrap();
        for (id, source) in [
            ("report", origin.clone()),
            ("user", Some(MessageOrigin::User)),
            ("cancelled", origin.clone()),
        ] {
            store
                .append_event(
                    "s",
                    &Event::InputQueued {
                        queue_id: id.into(),
                        text: "full report".into(),
                        origin: source,
                    },
                )
                .unwrap();
        }
        store
            .append_event(
                "s",
                &Event::InputCancelled {
                    queue_id: "cancelled".into(),
                },
            )
            .unwrap();
    }
    let store = Store::open(&db).unwrap();
    let queue = store.load_queued("s").unwrap();
    assert_eq!(queue.len(), 2);
    assert!(
        matches!(&queue[0].origin, Some(MessageOrigin::ChildReport { child_session_id, .. }) if child_session_id == "child")
    );
    assert!(matches!(queue[1].origin, Some(MessageOrigin::User)));
    let report = message(origin);
    store.append_message("s", &report).unwrap();
    store
        .append_event(
            "s",
            &Event::InputDelivered {
                queue_id: Some("report".into()),
                message: report,
            },
        )
        .unwrap();
    // A late queued event cannot resurrect input already delivered by another thread.
    store
        .append_event(
            "s",
            &Event::InputQueued {
                queue_id: "report".into(),
                text: "late duplicate".into(),
                origin: None,
            },
        )
        .unwrap();
    drop(store);
    let store = Store::open(&db).unwrap();
    assert_eq!(store.load_queued("s").unwrap().len(), 1);
    let history = store.load_events("s").unwrap();
    assert!(
        history.iter().any(|entry| matches!(&entry.event, Event::InputDelivered { message, .. } if matches!(message.origin, Some(MessageOrigin::ChildReport { .. }))))
    );
}

#[test]
fn old_messages_and_events_deserialize_without_origin() {
    let mut old = serde_json::to_value(message(None)).unwrap();
    old.as_object_mut().unwrap().remove("origin");
    assert!(serde_json::from_value::<Message>(old)
        .unwrap()
        .origin
        .is_none());
    let event: Event =
        serde_json::from_str(r#"{"type":"InputQueued","queue_id":"q","text":"old report"}"#)
            .unwrap();
    assert!(matches!(event, Event::InputQueued { origin: None, .. }));
}
