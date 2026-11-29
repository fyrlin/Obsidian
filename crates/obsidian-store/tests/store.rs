// SPDX-License-Identifier: Apache-2.0

use std::os::unix::fs::PermissionsExt;
use std::sync::Arc;
use std::time::Duration;

use obsidian_core::{ExecEvent, ExitEvent, ExitStatus, ForkEvent, RawEvent, Timestamp};
use obsidian_store::{
    EventFilter, EventKind, NewEvent, Retention, Store, WriterInput, WriterStats, spawn_writer,
};

const SEC: u64 = 1_000_000_000;
const T0: u64 = 1_764_331_200 * SEC;

fn at(secs: u64) -> Timestamp {
    Timestamp::from_nanos(T0 + secs * SEC)
}

fn fork(secs: u64, pid: u32, ppid: u32) -> NewEvent {
    NewEvent {
        event: RawEvent::Fork(ForkEvent {
            time: at(secs),
            pid,
            ppid,
            comm: "bash".into(),
            kernel_thread: false,
            cgroup_id: 7,
        }),
        uid: Some(1000),
        exe: Some("/usr/bin/bash".into()),
    }
}

fn exec(secs: u64, pid: u32, uid: u32, program: &str, args: &[&str]) -> NewEvent {
    NewEvent {
        event: RawEvent::Exec(ExecEvent {
            time: at(secs),
            pid,
            ppid: 1,
            uid,
            gid: uid,
            comm: program.rsplit('/').next().unwrap().into(),
            filename: program.into(),
            args: args.iter().map(|a| (*a).into()).collect(),
            args_truncated: false,
            cgroup_id: 7,
        }),
        uid: Some(uid),
        exe: Some(program.into()),
    }
}

fn exit(secs: u64, pid: u32, status: ExitStatus) -> NewEvent {
    NewEvent {
        event: RawEvent::Exit(ExitEvent {
            time: at(secs),
            pid,
            ppid: 1,
            status,
            started: at(secs - 1),
            comm: "ls".into(),
        }),
        uid: Some(1000),
        exe: None,
    }
}

/// Ten seconds of activity: a shell runs ls, then curl as root, then exits.
async fn sample_store() -> Store {
    let store = Store::in_memory().await.unwrap();
    store
        .insert(&[
            fork(1, 100, 1),
            exec(
                2,
                100,
                1000,
                "/usr/bin/ls",
                &["ls", "-la", "/tmp/100%_done"],
            ),
            exit(3, 100, ExitStatus::Code(0)),
            fork(5, 200, 1),
            exec(6, 200, 0, "/usr/bin/curl", &["curl", "https://example.net"]),
            exit(9, 200, ExitStatus::Signal(9)),
        ])
        .await
        .unwrap();
    store
}

fn kinds(events: &[obsidian_store::EventRow]) -> Vec<(u32, EventKind)> {
    events.iter().map(|e| (e.pid, e.kind)).collect()
}

#[tokio::test]
async fn returns_newest_first_and_round_trips_every_field() {
    let store = sample_store().await;
    let page = store
        .events(&EventFilter::default(), None, 100)
        .await
        .unwrap();
    assert_eq!(page.next, None);
    assert_eq!(page.events.len(), 6);
    assert_eq!(page.events[0].kind, EventKind::Exit);
    assert_eq!(page.events[0].exit_signal, Some(9));

    let ls = page
        .events
        .iter()
        .find(|e| e.pid == 100 && e.kind == EventKind::Exec)
        .unwrap();
    assert_eq!(ls.args.as_deref().unwrap(), ["ls", "-la", "/tmp/100%_done"]);
    assert_eq!((ls.uid, ls.gid), (Some(1000), Some(1000)));
    assert_eq!(ls.exe.as_deref(), Some("/usr/bin/ls"));

    // Rows turn back into the same events.
    let exported = store.export(&EventFilter::default(), 100).await.unwrap();
    let originals: Vec<_> = [
        fork(1, 100, 1),
        exec(
            2,
            100,
            1000,
            "/usr/bin/ls",
            &["ls", "-la", "/tmp/100%_done"],
        ),
        exit(3, 100, ExitStatus::Code(0)),
    ]
    .into_iter()
    .map(|n| n.event)
    .collect();
    let round_tripped: Vec<_> = exported[..3].iter().map(|e| e.to_raw()).collect();
    assert_eq!(round_tripped, originals);
}

#[tokio::test]
async fn filters_combine() {
    let store = sample_store().await;
    let query = |filter: EventFilter| {
        let store = store.clone();
        async move { kinds(&store.events(&filter, None, 100).await.unwrap().events) }
    };

    let execs = query(EventFilter {
        kinds: vec![EventKind::Exec],
        ..Default::default()
    })
    .await;
    assert_eq!(execs, [(200, EventKind::Exec), (100, EventKind::Exec)]);

    let pid = query(EventFilter {
        pid: Some(200),
        ..Default::default()
    })
    .await;
    assert_eq!(pid.len(), 3);

    let root = query(EventFilter {
        uid: Some(0),
        ..Default::default()
    })
    .await;
    assert_eq!(root, [(200, EventKind::Exec)]);

    let range = query(EventFilter {
        from: Some(at(2)),
        to: Some(at(6)),
        ..Default::default()
    })
    .await;
    assert_eq!(
        range,
        [
            (200, EventKind::Fork),
            (100, EventKind::Exit),
            (100, EventKind::Exec)
        ]
    );

    let text = query(EventFilter {
        text: Some("EXAMPLE.net".into()),
        ..Default::default()
    })
    .await;
    assert_eq!(text, [(200, EventKind::Exec)]);
}

#[tokio::test]
async fn text_search_is_literal() {
    let store = sample_store().await;
    let search = |text: &str| EventFilter {
        text: Some(text.into()),
        ..Default::default()
    };
    // % and _ are SQL wildcards; here they must match only themselves.
    assert_eq!(
        store
            .events(&search("100%_done"), None, 10)
            .await
            .unwrap()
            .events
            .len(),
        1
    );
    assert_eq!(
        store
            .events(&search("100%x"), None, 10)
            .await
            .unwrap()
            .events
            .len(),
        0
    );
    assert_eq!(
        store
            .events(&search("%"), None, 10)
            .await
            .unwrap()
            .events
            .len(),
        1
    );
    // A quote can't break out of the query.
    assert_eq!(
        store
            .events(&search("' OR 1=1 --"), None, 10)
            .await
            .unwrap()
            .events
            .len(),
        0
    );
}

#[tokio::test]
async fn pages_continue_where_the_last_one_ended() {
    let store = sample_store().await;
    let mut seen = Vec::new();
    let mut cursor = None;
    loop {
        let page = store
            .events(&EventFilter::default(), cursor, 4)
            .await
            .unwrap();
        seen.extend(kinds(&page.events));
        cursor = page.next;
        if cursor.is_none() {
            break;
        }
    }
    let all = kinds(
        &store
            .events(&EventFilter::default(), None, 100)
            .await
            .unwrap()
            .events,
    );
    assert_eq!(seen, all);

    // Cursors survive a round trip through text (they go in URLs).
    let page = store
        .events(&EventFilter::default(), None, 2)
        .await
        .unwrap();
    let next = page.next.unwrap();
    assert_eq!(next.to_string().parse::<obsidian_store::Cursor>(), Ok(next));
}

#[tokio::test]
async fn histogram_counts_per_bucket_and_kind() {
    let store = sample_store().await;
    let filter = EventFilter {
        from: Some(at(0)),
        to: Some(at(10)),
        ..Default::default()
    };
    let buckets = store.histogram(&filter, 2).await.unwrap();
    assert_eq!(buckets.len(), 2);
    assert_eq!(buckets[0].start, (T0 / 1_000_000));
    assert_eq!(
        (buckets[0].fork, buckets[0].exec, buckets[0].exit),
        (1, 1, 1)
    );
    assert_eq!(
        (buckets[1].fork, buckets[1].exec, buckets[1].exit),
        (1, 1, 1)
    );

    let execs = EventFilter {
        kinds: vec![EventKind::Exec],
        ..filter
    };
    let buckets = store.histogram(&execs, 10).await.unwrap();
    assert_eq!(buckets.iter().map(|b| b.exec).sum::<u64>(), 2);
    assert_eq!(buckets.iter().map(|b| b.fork + b.exit).sum::<u64>(), 0);
}

#[tokio::test]
async fn running_at_rebuilds_the_process_list() {
    let store = sample_store().await;
    let pids = |list: Vec<obsidian_core::SnapshotProcess>| {
        list.into_iter().map(|p| p.pid).collect::<Vec<_>>()
    };
    assert_eq!(pids(store.running_at(at(2)).await.unwrap()), [100]); // forked, not exec'd yet
    assert_eq!(
        pids(store.running_at(at(4)).await.unwrap()),
        Vec::<u32>::new()
    ); // ls exited
    let running = store.running_at(at(7)).await.unwrap();
    assert_eq!(pids(running.clone()), [200]);
    assert_eq!(running[0].comm, "curl".into());
    assert_eq!(running[0].args.len(), 2);
}

#[tokio::test]
async fn retention_deletes_old_events() {
    let store = sample_store().await;
    let retention = Retention {
        max_age: Duration::from_secs(5),
        max_bytes: u64::MAX,
    };
    let deleted = store.apply_retention(retention, at(9)).await.unwrap();
    assert_eq!(deleted, 3); // everything before second 4
    assert_eq!(store.stats().await.unwrap().events, 3);
}

#[tokio::test]
async fn retention_respects_the_size_limit() {
    let store = Store::in_memory().await.unwrap();
    let many: Vec<_> = (0..20_000)
        .map(|i| {
            exec(
                i,
                i as u32,
                1000,
                "/usr/bin/true",
                &["true", "x".repeat(50).as_str()],
            )
        })
        .collect();
    store.insert(&many).await.unwrap();
    let before = store.stats().await.unwrap();
    let limit = before.size_bytes / 2;
    let retention = Retention {
        max_age: Duration::from_secs(u64::MAX / SEC),
        max_bytes: limit,
    };
    store.apply_retention(retention, at(20_000)).await.unwrap();
    let after = store.stats().await.unwrap();
    assert!(after.size_bytes <= limit, "{} > {limit}", after.size_bytes);
    assert!(after.events > 0 && after.events < before.events);
    // The oldest went first.
    assert!(after.oldest.unwrap() > before.oldest.unwrap());
}

#[tokio::test]
async fn writer_batches_and_handles_clear() {
    let store = Store::in_memory().await.unwrap();
    let (tx, rx) = tokio::sync::mpsc::channel(100);
    let stats = Arc::new(WriterStats::default());
    let writer = spawn_writer(store.clone(), rx, Arc::clone(&stats));
    tx.send(WriterInput::Event(fork(1, 1, 0))).await.unwrap();
    tx.send(WriterInput::Clear).await.unwrap();
    tx.send(WriterInput::Event(fork(2, 2, 0))).await.unwrap();
    tx.send(WriterInput::Event(fork(3, 3, 0))).await.unwrap();
    drop(tx);
    writer.await.unwrap();
    let events = store
        .events(&EventFilter::default(), None, 10)
        .await
        .unwrap()
        .events;
    assert_eq!(events.iter().map(|e| e.pid).collect::<Vec<_>>(), [3, 2]);
    assert_eq!(stats.written.load(std::sync::atomic::Ordering::Relaxed), 3);
}

#[tokio::test]
async fn database_on_disk_is_private_and_persists() {
    let dir = std::env::temp_dir().join(format!("obsidian-store-test-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    {
        let store = Store::open(&dir).await.unwrap();
        store.insert(&[fork(1, 1, 0)]).await.unwrap();
    }
    let mode = std::fs::metadata(&dir).unwrap().permissions().mode() & 0o777;
    assert_eq!(mode, 0o700);
    let store = Store::open(&dir).await.unwrap();
    assert_eq!(store.stats().await.unwrap().events, 1);
    std::fs::remove_dir_all(&dir).unwrap();
}

#[tokio::test]
async fn sessions_are_stored_by_hash_and_expire() {
    let store = Store::in_memory().await.unwrap();
    let session = |hash: &str, last_used: u64| obsidian_store::SessionRow {
        token_hash: hash.into(),
        created: 1_000,
        last_used,
        user_agent: Some("Firefox".into()),
    };
    store.create_session(&session("aaaa", 1_000)).await.unwrap();
    store.create_session(&session("bbbb", 5_000)).await.unwrap();
    assert_eq!(
        store
            .session("aaaa")
            .await
            .unwrap()
            .unwrap()
            .user_agent
            .as_deref(),
        Some("Firefox")
    );
    assert_eq!(store.session("cccc").await.unwrap(), None);

    store.touch_session("aaaa", 9_000).await.unwrap();
    assert_eq!(
        store.session("aaaa").await.unwrap().unwrap().last_used,
        9_000
    );

    assert_eq!(store.delete_idle_sessions(6_000).await.unwrap(), 1); // bbbb
    assert_eq!(store.sessions().await.unwrap().len(), 1);
    assert_eq!(store.delete_sessions(None).await.unwrap(), 1);
    assert!(store.sessions().await.unwrap().is_empty());
}
