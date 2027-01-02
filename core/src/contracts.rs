//! Focused contract & boundary tests for Retty's four pure `retty-core` state machines:
//! `HostLifecycleCore`, `PasteUploadCore`, `NotifyCore`, and `RecoveryCore`.

use std::time::Duration;

use super::host_lifecycle::{HostEffect, HostEvent, HostIdentity, HostLifecycleCore, HostPhase};
use super::notify::{
    AlertKind, BELL_COOLDOWN_SECS, CHIME_MIN_GAP_SECS, NotifyCore, NotifyEffect, NotifyEvent,
    NotifyPolicy, NotifyScope, SessionActivity, SessionSignalSnapshot,
};
use super::paste_guard::{
    PasteAck, PasteEffect, PasteEvent, PasteSessionSnapshot, PasteUploadCore,
};
use super::recovery::{
    HEALTH_INTERVAL_MS, MIN_PROBE_INTERVAL_MS, RETRY_POLL_WAKE_MS, RecoveryCore, RecoveryEffect,
    RecoveryEvent, RecoverySessionSnapshot, RecoverySessionStatus, backoff_delay_ms,
    system_resumed,
};

fn ident(sock: &str, pid: u32, proto: u32, build: &str) -> HostIdentity {
    HostIdentity {
        socket: sock.into(),
        daemon_pid: Some(pid),
        daemon_protocol: Some(proto),
        daemon_build: Some(build.into()),
    }
}

fn snap(
    id: usize,
    page: &str,
    activity: SessionActivity,
    bell_count: u64,
) -> SessionSignalSnapshot {
    SessionSignalSnapshot {
        session_id: id,
        page_id: page.into(),
        machine_name: "host".into(),
        tab_title: format!("tab-{id}"),
        activity,
        bell_count,
    }
}

#[test]
fn host_lifecycle_transitions_fencing_and_sibling_isolation() {
    let mut core = HostLifecycleCore::new();
    let h1_v1 = ident("/h1.sock", 10, 19, "1.9.1+a");
    let h1_v2 = ident("/h1.sock", 20, 19, "1.9.1+b");
    let h2 = ident("/h2.sock", 99, 19, "1.9.1+a");

    let fx_h2 = core.step(HostEvent::Attach {
        host: "h2".into(),
        machine_name: "S".into(),
        identity: h2.clone(),
    });
    assert!(matches!(
        fx_h2.as_slice(),
        [HostEffect::Watch {
            force_restart: false,
            reseed_notify: false,
            ..
        }]
    ));
    let h2_gen = core.generation("h2").cloned().unwrap();

    // Idle -> Attached
    let fx = core.step(HostEvent::Attach {
        host: "h1".into(),
        machine_name: "P".into(),
        identity: h1_v1.clone(),
    });
    assert!(matches!(
        fx.as_slice(),
        [HostEffect::Watch {
            force_restart: false,
            reseed_notify: false,
            ..
        }]
    ));
    let g1 = core.generation("h1").unwrap().generation;

    // Identical Attach is idempotent no-op.
    assert!(
        core.step(HostEvent::Attach {
            host: "h1".into(),
            machine_name: "P".into(),
            identity: h1_v1,
        })
        .is_empty()
    );

    // Same-socket daemon upgrade advances generation and forces restart.
    let fx = core.step(HostEvent::DaemonUpgraded {
        host: "h1".into(),
        machine_name: "P".into(),
        identity: h1_v2,
    });
    assert!(matches!(
        fx.as_slice(),
        [HostEffect::Watch {
            force_restart: true,
            reseed_notify: false,
            ..
        }]
    ));
    assert!(core.generation("h1").unwrap().generation > g1);

    // Route switch also advances generation.
    let g2 = core.generation("h1").unwrap().generation;
    let fx = core.step(HostEvent::RouteSwitched {
        host: "h1".into(),
        machine_name: "P".into(),
        identity: ident("/h1-alt.sock", 20, 19, "1.9.1+b"),
    });
    assert!(matches!(
        fx.as_slice(),
        [HostEffect::Watch {
            force_restart: true,
            reseed_notify: false,
            ..
        }]
    ));
    assert!(core.generation("h1").unwrap().generation > g2);

    // Detach -> Attach sets reseed_notify = true.
    assert_eq!(
        core.step(HostEvent::Detach { host: "h1".into() }),
        vec![HostEffect::Detach { host: "h1".into() }]
    );
    assert_eq!(core.phase("h1"), HostPhase::Detached);
    assert!(core.generation("h1").is_none());
    let fx = core.step(HostEvent::Attach {
        host: "h1".into(),
        machine_name: "P".into(),
        identity: ident("/h1-alt.sock", 20, 19, "1.9.1+b"),
    });
    assert!(matches!(
        fx.as_slice(),
        [HostEffect::Watch {
            force_restart: false,
            reseed_notify: true,
            ..
        }]
    ));

    // Kill clears state and reports was_attached.
    assert_eq!(
        core.step(HostEvent::Kill { host: "h1".into() }),
        vec![HostEffect::Kill {
            host: "h1".into(),
            was_attached: true,
        }]
    );
    assert_eq!(core.phase("h1"), HostPhase::Idle);
    assert_eq!(core.generation("h2").cloned(), Some(h2_gen));
    assert_eq!(core.phase("h2"), HostPhase::Attached);
}

#[test]
fn paste_upload_guards_cancel_defer_and_sibling_isolation() {
    let mut core = PasteUploadCore::new();
    let s1 = PasteSessionSnapshot {
        terminal: 1,
        alive: true,
        visible: true,
        session_instance: 10,
        input_version: 5,
    };
    let s2 = Some(PasteSessionSnapshot {
        terminal: 2,
        alive: true,
        visible: true,
        session_instance: 20,
        input_version: 9,
    });

    // Disallowed start is a no-op.
    assert!(
        core.step(PasteEvent::StartUpload {
            terminal: 1,
            session_instance: 10,
            input_version: 5,
            can_paste: false,
        })
        .is_empty()
    );

    // Start upload on T1; duplicate start returns Busy.
    let fx = core.step(PasteEvent::StartUpload {
        terminal: 1,
        session_instance: 10,
        input_version: 5,
        can_paste: true,
    });
    let g1 = match fx.as_slice() {
        [PasteEffect::SpawnUpload { guard }] => *guard,
        other => panic!("expected SpawnUpload, got {other:?}"),
    };
    assert_eq!(
        core.step(PasteEvent::StartUpload {
            terminal: 1,
            session_instance: 10,
            input_version: 5,
            can_paste: true,
        }),
        vec![PasteEffect::Acknowledge(PasteAck::Busy)]
    );

    // Stale instance completion is silently dropped.
    assert!(
        core.step(PasteEvent::UploadCompleted {
            guard: g1,
            result: Ok("'/tmp/a.png'".into()),
            current_session: Some(PasteSessionSnapshot {
                session_instance: 11,
                ..s1
            }),
            can_paste: true,
            preedit_active: false,
        })
        .is_empty()
    );
    assert!(!core.has_deferred(1));

    // Restart T1 upload and test input-moved -> defer -> TakeDeferred.
    let g2 = match core
        .step(PasteEvent::StartUpload {
            terminal: 1,
            session_instance: 10,
            input_version: 5,
            can_paste: true,
        })
        .as_slice()
    {
        [PasteEffect::SpawnUpload { guard }] => *guard,
        other => panic!("expected SpawnUpload, got {other:?}"),
    };
    let fx = core.step(PasteEvent::UploadCompleted {
        guard: g2,
        result: Ok("'/tmp/b.png'".into()),
        current_session: Some(PasteSessionSnapshot {
            input_version: 6,
            ..s1
        }),
        can_paste: true,
        preedit_active: false,
    });
    assert_eq!(fx, vec![PasteEffect::Acknowledge(PasteAck::Deferred)]);
    assert!(core.has_deferred(1));
    assert!(!core.has_deferred(2));

    // TakeDeferred is blocked while preedit is active, then pastes once clear.
    assert!(
        core.step(PasteEvent::TakeDeferred {
            terminal: 1,
            can_paste: true,
            preedit_active: true,
        })
        .is_empty()
    );
    assert_eq!(
        core.step(PasteEvent::TakeDeferred {
            terminal: 1,
            can_paste: true,
            preedit_active: false,
        }),
        vec![PasteEffect::PasteText {
            terminal: 1,
            text: "'/tmp/b.png'".into(),
        }]
    );

    // Cancel while in flight swallows late completion and emits Cancelled.
    let g3 = match core
        .step(PasteEvent::StartUpload {
            terminal: 2,
            session_instance: 20,
            input_version: 9,
            can_paste: true,
        })
        .as_slice()
    {
        [PasteEffect::SpawnUpload { guard }] => *guard,
        other => panic!("expected SpawnUpload, got {other:?}"),
    };
    assert_eq!(
        core.step(PasteEvent::CancelUpload { terminal: 2 }),
        vec![
            PasteEffect::CancelToken { terminal: 2 },
            PasteEffect::Acknowledge(PasteAck::Cancelling),
        ]
    );
    assert_eq!(
        core.step(PasteEvent::UploadCompleted {
            guard: g3,
            result: Ok("'/tmp/c.png'".into()),
            current_session: s2,
            can_paste: true,
            preedit_active: false,
        }),
        vec![PasteEffect::Acknowledge(PasteAck::Cancelled)]
    );

    // Failed upload warns cache error.
    let g4 = match core
        .step(PasteEvent::StartUpload {
            terminal: 1,
            session_instance: 10,
            input_version: 5,
            can_paste: true,
        })
        .as_slice()
    {
        [PasteEffect::SpawnUpload { guard }] => *guard,
        other => panic!("expected SpawnUpload, got {other:?}"),
    };
    assert_eq!(
        core.step(PasteEvent::UploadCompleted {
            guard: g4,
            result: Err("disk full".into()),
            current_session: Some(s1),
            can_paste: true,
            preedit_active: false,
        }),
        vec![PasteEffect::WarnCacheFailed("disk full".into())]
    );
}

#[test]
fn notify_core_boundaries_dedup_priority_and_wake_math() {
    // Cover has_pending, settle-delay boundaries, bell cooldown, chime gap, scope, and wake delta.
    let mut core = NotifyCore::new(NotifyPolicy {
        hud_enabled: true,
        sound_enabled: true,
        only_when_unfocused: true,
        focused_bell_sound: false,
        settle_delay_secs: 5,
        scope: NotifyScope::All,
    });
    assert!(!core.has_pending());

    core.step(
        NotifyEvent::FocusChanged {
            window_focused: true,
            focused_session: Some(1),
        },
        0.0,
    );
    // Initial observations seed baseline without alerting or pending.
    core.step(
        NotifyEvent::SessionObserved(snap(2, "p1", SessionActivity::Idle, 0)),
        1.0,
    );
    core.step(
        NotifyEvent::SessionObserved(snap(3, "p1", SessionActivity::Idle, 0)),
        1.0,
    );
    core.step(
        NotifyEvent::SessionObserved(snap(4, "p1", SessionActivity::Idle, 0)),
        1.0,
    );
    core.step(
        NotifyEvent::SessionObserved(snap(5, "p1", SessionActivity::Idle, 0)),
        1.0,
    );
    assert!(!core.has_pending());

    // Exact settle-delay boundary for Done (5.0s) requires Working -> Done edge.
    core.step(
        NotifyEvent::SessionObserved(snap(2, "p1", SessionActivity::Working, 0)),
        1.0,
    );
    let fx = core.step(
        NotifyEvent::SessionObserved(snap(2, "p1", SessionActivity::Done, 0)),
        1.0,
    );
    assert!(core.has_pending());
    assert!(fx.iter().any(|e| matches!(e, NotifyEffect::WakeAfter(d) if (*d - Duration::from_secs(5)).abs_diff(Duration::from_millis(50)) == Duration::ZERO || (*d).as_secs_f64() > 4.9)));

    core.step(NotifyEvent::Tick, 5.99);
    assert!(core.active_alerts().is_empty());
    assert!(core.has_pending());
    let fx_due = core.step(NotifyEvent::Tick, 6.0);
    assert!(!core.has_pending());
    assert_eq!(core.active_alerts().len(), 1);
    assert_eq!(core.active_alerts()[0].kind, AlertKind::Done);
    assert!(fx_due.contains(&NotifyEffect::PlayChime(AlertKind::Done)));

    // Urgent Blocked (1.0s settle) fires at 7.0, suppresses duplicate Bell within BELL_COOLDOWN_SECS,
    // and chime gap blocks a second chime within CHIME_MIN_GAP_SECS.
    core.step(
        NotifyEvent::SessionObserved(snap(3, "p1", SessionActivity::Blocked, 0)),
        6.0,
    );
    let fx_blocked = core.step(NotifyEvent::Tick, 6.0 + 1.0);
    assert_eq!(core.active_alerts().len(), 2);
    assert!(fx_blocked.contains(&NotifyEffect::PlayChime(AlertKind::Blocked)));

    // Bell inside cooldown after typed alert is suppressed.
    core.step(
        NotifyEvent::SessionObserved(snap(3, "p1", SessionActivity::Blocked, 1)),
        6.0 + BELL_COOLDOWN_SECS - 0.1,
    );
    assert!(!core.has_pending());

    // Zero-delay policy emits immediately and verifies chime gap + max-3 Blocked-preserving eviction.
    core.step(
        NotifyEvent::PolicyUpdated(NotifyPolicy {
            hud_enabled: true,
            sound_enabled: true,
            only_when_unfocused: true,
            focused_bell_sound: false,
            settle_delay_secs: 0,
            scope: NotifyScope::All,
        }),
        10.0,
    );
    let fx_err = core.step(
        NotifyEvent::SessionObserved(snap(4, "p1", SessionActivity::Error, 0)),
        10.0,
    );
    assert!(fx_err.contains(&NotifyEffect::PlayChime(AlertKind::Error)));
    assert_eq!(core.active_alerts().len(), 3);

    // Chime within CHIME_MIN_GAP_SECS is suppressed; 4th card evicts Done/Error, NOT Blocked!
    core.step(
        NotifyEvent::SessionObserved(snap(5, "p1", SessionActivity::Working, 0)),
        10.0,
    );
    let fx_done2 = core.step(
        NotifyEvent::SessionObserved(snap(5, "p1", SessionActivity::Done, 0)),
        10.0 + CHIME_MIN_GAP_SECS - 0.1,
    );
    assert!(
        !fx_done2
            .iter()
            .any(|e| matches!(e, NotifyEffect::PlayChime(_)))
    );
    assert_eq!(core.active_alerts().len(), 3);
    assert!(
        core.active_alerts()
            .iter()
            .any(|a| a.session_id == 3 && a.kind == AlertKind::Blocked),
        "Blocked card must survive eviction over lower-priority cards"
    );

    // ImportantOnly scope filters out Done/Bell.
    core.step(NotifyEvent::Tick, 50.0);
    core.step(
        NotifyEvent::PolicyUpdated(NotifyPolicy {
            hud_enabled: true,
            sound_enabled: false,
            only_when_unfocused: true,
            focused_bell_sound: false,
            settle_delay_secs: 0,
            scope: NotifyScope::ImportantOnly,
        }),
        50.0,
    );
    core.step(
        NotifyEvent::SessionObserved(snap(2, "p1", SessionActivity::Working, 0)),
        50.0,
    );
    core.step(
        NotifyEvent::SessionObserved(snap(2, "p1", SessionActivity::Done, 0)),
        50.1,
    );
    assert!(core.active_alerts().is_empty());

    // WakeAfter uses remaining delta (`expires_at - now`), never `expires_at + now`.
    let fx_b = core.step(
        NotifyEvent::SessionObserved(snap(2, "p1", SessionActivity::Blocked, 0)),
        100.0,
    );
    let wake = fx_b.iter().find_map(|e| match e {
        NotifyEffect::WakeAfter(d) => Some(*d),
        _ => None,
    });
    assert!(
        wake.is_some_and(|d| d > Duration::from_secs(14) && d <= Duration::from_secs(15)),
        "expected ~15s wake delta, got {wake:?}"
    );
    // Activate jumps to exact session and removes only that alert.
    let alert_id = core.active_alerts()[0].id;
    let fx_act = core.step(NotifyEvent::Activate(alert_id), 101.0);
    assert!(fx_act.contains(&NotifyEffect::FocusSession {
        session_id: 2,
        page_id: "p1".into(),
    }));
    assert!(core.active_alerts().is_empty());
}

#[test]
fn notify_core_unifies_focused_bell_under_policy() {
    let mut core = NotifyCore::new(NotifyPolicy {
        hud_enabled: true,
        sound_enabled: true,
        only_when_unfocused: true,
        focused_bell_sound: false,
        settle_delay_secs: 5,
        scope: NotifyScope::All,
    });
    core.step(
        NotifyEvent::FocusChanged {
            window_focused: true,
            focused_session: Some(1),
        },
        0.0,
    );
    // Baseline seed produces no flash, card, or chime.
    assert!(
        core.step(
            NotifyEvent::SessionObserved(snap(1, "p1", SessionActivity::Idle, 0)),
            1.0,
        )
        .is_empty()
    );

    // Focused BEL suppresses HUD cards and chime by default, emitting only FlashBell immediately.
    let fx1 = core.step(
        NotifyEvent::SessionObserved(snap(1, "p1", SessionActivity::Idle, 1)),
        2.0,
    );
    assert_eq!(
        fx1,
        vec![NotifyEffect::FlashBell {
            session_id: 1,
            bell_count: 1,
        }]
    );
    assert!(core.active_alerts().is_empty());
    assert!(!core.has_pending());

    // Subsequent focused BEL in Idle still triggers FlashBell (not muted by notified_idle_cycle),
    // and enabling focused_bell_sound shares CHIME_MIN_GAP_SECS throttling.
    core.step(
        NotifyEvent::PolicyUpdated(NotifyPolicy {
            focused_bell_sound: true,
            ..core.policy()
        }),
        3.0,
    );
    let fx2 = core.step(
        NotifyEvent::SessionObserved(snap(1, "p1", SessionActivity::Idle, 2)),
        4.0,
    );
    assert_eq!(
        fx2,
        vec![
            NotifyEffect::FlashBell {
                session_id: 1,
                bell_count: 2,
            },
            NotifyEffect::PlayChime(AlertKind::Bell),
        ]
    );
    // Rapid repeat inside CHIME_MIN_GAP_SECS suppresses second chime while keeping visual flash.
    let fx3 = core.step(
        NotifyEvent::SessionObserved(snap(1, "p1", SessionActivity::Idle, 3)),
        4.0 + CHIME_MIN_GAP_SECS - 0.1,
    );
    assert_eq!(
        fx3,
        vec![NotifyEffect::FlashBell {
            session_id: 1,
            bell_count: 3,
        }]
    );

    // Switching away does not replay the focused bell in background HUD.
    core.step(
        NotifyEvent::FocusChanged {
            window_focused: true,
            focused_session: Some(2),
        },
        5.0,
    );
    core.step(
        NotifyEvent::SessionObserved(snap(1, "p1", SessionActivity::Idle, 3)),
        6.0,
    );
    assert!(!core.has_pending());

    // Refocus session 1 and verify ImportantOnly & Off delivery silence focused BEL uniformly.
    core.step(
        NotifyEvent::FocusChanged {
            window_focused: true,
            focused_session: Some(1),
        },
        7.0,
    );
    core.step(
        NotifyEvent::PolicyUpdated(NotifyPolicy {
            scope: NotifyScope::ImportantOnly,
            ..core.policy()
        }),
        7.0,
    );
    assert!(
        core.step(
            NotifyEvent::SessionObserved(snap(1, "p1", SessionActivity::Idle, 4)),
            8.0,
        )
        .is_empty()
    );

    // Off delivery (hud_enabled = false, sound_enabled = false) silences both flash and chime.
    core.step(
        NotifyEvent::PolicyUpdated(NotifyPolicy {
            hud_enabled: false,
            sound_enabled: false,
            only_when_unfocused: true,
            focused_bell_sound: true,
            settle_delay_secs: 5,
            scope: NotifyScope::All,
        }),
        8.5,
    );
    assert!(
        core.step(
            NotifyEvent::SessionObserved(snap(1, "p1", SessionActivity::Idle, 5)),
            8.6,
        )
        .is_empty()
    );

    // Sound-only (hud_enabled = false, sound_enabled = true) chimes without visual flash.
    core.step(
        NotifyEvent::PolicyUpdated(NotifyPolicy {
            hud_enabled: false,
            sound_enabled: true,
            only_when_unfocused: true,
            focused_bell_sound: true,
            settle_delay_secs: 5,
            scope: NotifyScope::All,
        }),
        9.0,
    );
    assert_eq!(
        core.step(
            NotifyEvent::SessionObserved(snap(1, "p1", SessionActivity::Idle, 6)),
            10.0,
        ),
        vec![NotifyEffect::PlayChime(AlertKind::Bell)]
    );
}

#[test]
fn recovery_core_backoff_clock_skew_and_probe_fencing() {
    assert_eq!(backoff_delay_ms(0), 1_000);
    assert_eq!(backoff_delay_ms(1), 2_000);
    assert!(backoff_delay_ms(10) <= 60_000);
    assert!(!system_resumed(1_000, 10_000, 2_000, 11_000));
    assert!(system_resumed(1_000, 10_000, 2_000, 25_000));
    assert!(system_resumed(5_000, 10_000, 6_000, 9_000));

    let mut core = RecoveryCore::new();
    let sessions = vec![RecoverySessionSnapshot {
        id: 1,
        host: "h1".into(),
        hosted_remote: true,
        has_daemon_id: true,
        status: RecoverySessionStatus::Running,
    }];

    // First tick seeds clock and starts initial periodic probe; second tick schedules wake.
    let fx0 = core.step(RecoveryEvent::Tick {
        now_mono_ms: 100,
        now_wall_ms: 1_000,
        window_focused: true,
        sessions: sessions.clone(),
    });
    let init_probe = fx0
        .iter()
        .find_map(|e| match e {
            RecoveryEffect::StartProbe { host, probe_id } if host == "h1" => Some(*probe_id),
            _ => None,
        })
        .expect("expected initial periodic StartProbe");
    assert!(
        core.step(RecoveryEvent::ProbeFinished {
            host: "h1".into(),
            probe_id: init_probe,
            current_generation: true,
            ok: true,
            error: None,
        })
        .is_empty()
    );
    let fx = core.step(RecoveryEvent::Tick {
        now_mono_ms: 150,
        now_wall_ms: 1_050,
        window_focused: true,
        sessions: sessions.clone(),
    });
    assert!(fx.iter().any(|e| matches!(e, RecoveryEffect::WakeAfter(d) if *d <= Duration::from_millis(HEALTH_INTERVAL_MS))));

    // NetworkChanged triggers coalesced probe immediately after MIN_PROBE_INTERVAL_MS.
    core.step(RecoveryEvent::NetworkChanged);
    let fx_probe = core.step(RecoveryEvent::Tick {
        now_mono_ms: 100 + MIN_PROBE_INTERVAL_MS,
        now_wall_ms: 1_000 + MIN_PROBE_INTERVAL_MS,
        window_focused: true,
        sessions: sessions.clone(),
    });
    let probe_id = fx_probe
        .iter()
        .find_map(|e| match e {
            RecoveryEffect::StartProbe { host, probe_id } if host == "h1" => Some(*probe_id),
            _ => None,
        })
        .expect("expected StartProbe");

    // Stale probe_id is silently ignored.
    assert!(
        core.step(RecoveryEvent::ProbeFinished {
            host: "h1".into(),
            probe_id: probe_id + 99,
            current_generation: true,
            ok: false,
            error: Some("stale".into()),
        })
        .is_empty()
    );

    // Current failing probe disconnects host sessions.
    let fx_fail = core.step(RecoveryEvent::ProbeFinished {
        host: "h1".into(),
        probe_id,
        current_generation: true,
        ok: false,
        error: Some("down".into()),
    });
    assert_eq!(
        fx_fail,
        vec![RecoveryEffect::DisconnectHostSessions {
            host: "h1".into(),
            error: "down".into(),
        }]
    );
    const { assert!(RETRY_POLL_WAKE_MS > 0) };
}

fn board_snap(
    page_id: &str,
    human_unread: usize,
    latest_human_seq: u64,
    unpicked_count: usize,
    epoch: u64,
) -> super::notify::BoardSignalSnapshot {
    super::notify::BoardSignalSnapshot {
        page_id: page_id.into(),
        workspace_label: format!("ws-{page_id}"),
        machine_name: "host".into(),
        human_unread,
        latest_human_seq,
        unpicked_count,
        epoch,
    }
}

#[test]
fn notify_core_board_edge_denoising_and_epoch_reset() {
    use super::notify::{
        AlertTarget, BOARD_MENTION_TTL_SECS, BoardAlertReason, NotifyAction, NotifyAlertKind,
    };

    let mut core = NotifyCore::default();

    // 1. BoardSeeded seeds baseline without HUD toast or chime, while updating badge counts.
    let seeded = core.step_unified(NotifyEvent::BoardSeeded(board_snap("p1", 2, 5, 0, 1)), 1.0);
    assert_eq!(
        seeded,
        vec![NotifyAction::BoardBadgeChanged {
            page_id: "p1".into(),
            human_unread: 2,
            unpicked_count: 0,
        }]
    );
    assert!(core.active_board_alerts().is_empty());
    assert_eq!(core.board_unread("p1"), 2);
    assert_eq!(core.total_board_unread(), 2);
    assert!(!core.needs_board_observe("p1", 1, 5, 2, 0));

    // 2. Repeated identical BoardObserved snapshots emit zero duplicate alerts/chimes/actions.
    assert!(
        core.step_unified(
            NotifyEvent::BoardObserved(board_snap("p1", 2, 5, 0, 1)),
            2.0,
        )
        .is_empty()
    );
    assert!(core.active_board_alerts().is_empty());

    // 3. Increasing latest_human_seq emits BoardMention HUD card, chime, badge update, and 15s wake.
    let fx_mention = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 3, 6, 0, 1)),
        10.0,
    );
    assert_eq!(core.active_board_alerts().len(), 1);
    assert_eq!(
        core.active_board_alerts()[0].reason,
        BoardAlertReason::Mention
    );
    assert_eq!(
        core.active_board_alerts()[0].target(),
        AlertTarget::Board {
            page_id: "p1".into()
        }
    );
    assert!(fx_mention.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));
    assert!(fx_mention.contains(&NotifyAction::BoardBadgeChanged {
        page_id: "p1".into(),
        human_unread: 3,
        unpicked_count: 0,
    }));
    let wake = fx_mention.iter().find_map(|a| match a {
        NotifyAction::WakeAfter(d) => Some(*d),
        _ => None,
    });
    assert!(
        wake.is_some_and(|d| {
            d > Duration::from_secs_f64(BOARD_MENTION_TTL_SECS - 0.1)
                && d <= Duration::from_secs_f64(BOARD_MENTION_TTL_SECS)
        }),
        "expected ~15s wake delta, got {wake:?}"
    );

    // Repeated identical snapshot after alert emits nothing.
    assert!(
        core.step_unified(
            NotifyEvent::BoardObserved(board_snap("p1", 3, 6, 0, 1)),
            12.0,
        )
        .is_empty()
    );

    // 4. Clearing human_unread to 0 clears active board card and resets badge to 0.
    let fx_clear = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 0, 6, 0, 1)),
        13.0,
    );
    assert!(core.active_board_alerts().is_empty());
    assert_eq!(core.board_unread("p1"), 0);
    assert!(fx_clear.contains(&NotifyAction::BoardBadgeChanged {
        page_id: "p1".into(),
        human_unread: 0,
        unpicked_count: 0,
    }));
    assert!(fx_clear.contains(&NotifyAction::SyncHud(Vec::new())));

    // 5. Stale epoch (< current) is silently ignored.
    assert!(
        core.step_unified(
            NotifyEvent::BoardObserved(board_snap("p1", 9, 99, 3, 0)),
            14.0,
        )
        .is_empty()
    );
    assert_eq!(core.board_unread("p1"), 0);
    assert!(core.active_board_alerts().is_empty());

    // 6. Epoch reset (1 -> 2) with empty snapshot produces no alert; then new epoch seq 1 (< old 6) fires!
    assert!(
        core.step_unified(
            NotifyEvent::BoardObserved(board_snap("p1", 0, 0, 0, 2)),
            15.0,
        )
        .is_empty()
    );
    let fx_epoch2 = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 1, 1, 0, 2)),
        16.0,
    );
    assert_eq!(core.active_board_alerts().len(), 1);
    assert!(fx_epoch2.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));

    // Direct epoch jump (2 -> 3) straight to seq 1 fires even without an intermediate empty snapshot.
    let fx_epoch3 = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 1, 1, 0, 3)),
        20.0,
    );
    assert_eq!(core.active_board_alerts().len(), 1);
    assert!(fx_epoch3.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));

    // Epoch reset (3 -> 4) to empty clears lingering active card from epoch 3.
    let fx_epoch4_empty = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 0, 0, 0, 4)),
        21.0,
    );
    assert!(core.active_board_alerts().is_empty());
    assert!(fx_epoch4_empty.contains(&NotifyAction::SyncHud(Vec::new())));

    // 7. Unpicked escalation gauge: 0 -> 1 fires Unpicked, 1 -> 1 silent, 1 -> 0 clears, 0 -> 1 re-triggers.
    let fx_unpicked1 = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 0, 0, 1, 4)),
        30.0,
    );
    assert_eq!(core.active_board_alerts().len(), 1);
    assert_eq!(
        core.active_board_alerts()[0].reason,
        BoardAlertReason::Unpicked
    );
    assert_eq!(core.board_unpicked("p1"), 1);
    assert!(fx_unpicked1.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));

    assert!(
        core.step_unified(
            NotifyEvent::BoardObserved(board_snap("p1", 0, 0, 1, 4)),
            31.0,
        )
        .is_empty()
    );
    let fx_picked = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 0, 0, 0, 4)),
        32.0,
    );
    assert!(core.active_board_alerts().is_empty());
    assert!(fx_picked.contains(&NotifyAction::SyncHud(Vec::new())));

    let fx_unpicked2 = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 0, 0, 1, 4)),
        35.0,
    );
    assert_eq!(core.active_board_alerts().len(), 1);
    assert!(fx_unpicked2.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));
}

#[test]
fn notify_core_board_focus_suppression_policy_and_activate() {
    use super::notify::{NotifyAction, NotifyAlertKind};

    let mut core = NotifyCore::new(NotifyPolicy {
        hud_enabled: true,
        sound_enabled: true,
        only_when_unfocused: true,
        focused_bell_sound: false,
        settle_delay_secs: 0,
        scope: NotifyScope::All,
    });

    // Window focused and viewing board "p1" suppresses toast + chime for "p1".
    core.step_unified(
        NotifyEvent::FocusChanged {
            window_focused: true,
            focused_session: Some(1),
        },
        0.0,
    );
    core.step_unified(
        NotifyEvent::BoardFocusChanged {
            viewing_board_page: Some("p1".into()),
        },
        0.0,
    );
    assert_eq!(core.viewing_board_page(), Some("p1"));

    let fx_suppressed = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 1, 1, 0, 1)),
        1.0,
    );
    assert_eq!(
        fx_suppressed,
        vec![NotifyAction::BoardBadgeChanged {
            page_id: "p1".into(),
            human_unread: 1,
            unpicked_count: 0,
        }]
    );
    assert!(core.active_board_alerts().is_empty());

    // Closing board "p1" does NOT replay the already-observed mention.
    assert!(
        core.step_unified(
            NotifyEvent::BoardFocusChanged {
                viewing_board_page: None,
            },
            2.0,
        )
        .is_empty()
    );
    assert!(
        core.step_unified(
            NotifyEvent::BoardObserved(board_snap("p1", 1, 1, 0, 1)),
            2.5,
        )
        .is_empty()
    );

    // Viewing "p1" while receiving mention on "p2" DOES fire HUD + chime.
    core.step_unified(
        NotifyEvent::BoardFocusChanged {
            viewing_board_page: Some("p1".into()),
        },
        3.0,
    );
    let fx_other = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p2", 1, 1, 0, 1)),
        4.0,
    );
    assert_eq!(core.active_board_alerts().len(), 1);
    assert_eq!(core.active_board_alerts()[0].page_id, "p2");
    assert!(fx_other.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));

    // Focusing board "p2" while window focused dismisses "p2"'s active alert.
    let fx_focus_p2 = core.step_unified(
        NotifyEvent::BoardFocusChanged {
            viewing_board_page: Some("p2".into()),
        },
        5.0,
    );
    assert!(core.active_board_alerts().is_empty());
    assert!(fx_focus_p2.contains(&NotifyAction::SyncHud(Vec::new())));

    // Unfocusing the window allows board "p2" to fire even while viewing_board_page == Some("p2").
    core.step_unified(
        NotifyEvent::FocusChanged {
            window_focused: false,
            focused_session: Some(1),
        },
        6.0,
    );
    let fx_unfocused = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p2", 2, 2, 0, 1)),
        7.0,
    );
    assert_eq!(core.active_board_alerts().len(), 1);
    assert!(fx_unfocused.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));

    // Refocusing the window auto-dismisses the currently viewed board's active alert.
    let fx_refocus = core.step_unified(
        NotifyEvent::FocusChanged {
            window_focused: true,
            focused_session: Some(1),
        },
        8.0,
    );
    assert!(core.active_board_alerts().is_empty());
    assert!(fx_refocus.contains(&NotifyAction::SyncHud(Vec::new())));

    // ImportantOnly scope allows BoardMention while continuing to block session Done.
    core.step_unified(
        NotifyEvent::BoardFocusChanged {
            viewing_board_page: None,
        },
        9.0,
    );
    core.step_unified(
        NotifyEvent::PolicyUpdated(NotifyPolicy {
            hud_enabled: true,
            sound_enabled: true,
            only_when_unfocused: true,
            focused_bell_sound: false,
            settle_delay_secs: 0,
            scope: NotifyScope::ImportantOnly,
        }),
        9.0,
    );
    let fx_imp = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 2, 2, 0, 1)),
        10.0,
    );
    assert_eq!(core.active_board_alerts().len(), 1);
    assert!(fx_imp.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));

    // Activate on a board alert removes it and emits FocusBoard { page_id }.
    let board_alert_id = core.active_board_alerts()[0].id;
    let fx_act = core.step_unified(NotifyEvent::Activate(board_alert_id), 11.0);
    assert!(fx_act.contains(&NotifyAction::FocusBoard {
        page_id: "p1".into(),
    }));
    assert!(core.active_board_alerts().is_empty());

    // Chime throttling (CHIME_MIN_GAP_SECS) is shared across board mentions.
    let fx_c1 = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 3, 3, 0, 1)),
        20.0,
    );
    assert!(fx_c1.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));
    let fx_c2 = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p2", 3, 3, 0, 1)),
        20.0 + CHIME_MIN_GAP_SECS - 0.1,
    );
    assert!(
        !fx_c2
            .iter()
            .any(|a| matches!(a, NotifyAction::PlayChime(_)))
    );
    assert_eq!(core.active_board_alerts().len(), 2);

    // Sound-only mode chimes without creating HUD cards.
    core.step_unified(
        NotifyEvent::PolicyUpdated(NotifyPolicy {
            hud_enabled: false,
            sound_enabled: true,
            only_when_unfocused: true,
            focused_bell_sound: false,
            settle_delay_secs: 0,
            scope: NotifyScope::ImportantOnly,
        }),
        30.0,
    );
    assert!(core.active_board_alerts().is_empty());
    let fx_sound_only = core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 4, 4, 0, 1)),
        31.0,
    );
    assert!(core.active_board_alerts().is_empty());
    assert!(fx_sound_only.contains(&NotifyAction::PlayChime(NotifyAlertKind::BoardMention)));
}

#[test]
fn notify_core_board_sibling_isolation_eviction_removal_and_ttl_boundaries() {
    use super::notify::{AlertTarget, BOARD_MENTION_TTL_SECS, NotifyAction, NotifyAlertKind};

    let mut core = NotifyCore::new(NotifyPolicy {
        hud_enabled: true,
        sound_enabled: false,
        only_when_unfocused: true,
        focused_bell_sound: false,
        settle_delay_secs: 0,
        scope: NotifyScope::All,
    });
    core.step_unified(
        NotifyEvent::FocusChanged {
            window_focused: true,
            focused_session: Some(1),
        },
        0.0,
    );
    // Seed sessions 2, 3, 4.
    for sid in [2usize, 3, 4] {
        core.step_unified(
            NotifyEvent::SessionObserved(snap(sid, "p1", SessionActivity::Working, 0)),
            1.0,
        );
    }

    // 1. Sibling zero-crosstalk & global MAX_VISIBLE_ALERTS = 3 eviction priority:
    // Create Blocked(s2), Done(s3), BoardMention(p1), then Done(s4).
    core.step_unified(
        NotifyEvent::SessionObserved(snap(2, "p1", SessionActivity::Blocked, 0)),
        2.0,
    );
    core.step_unified(
        NotifyEvent::SessionObserved(snap(3, "p1", SessionActivity::Done, 0)),
        3.0,
    );
    core.step_unified(
        NotifyEvent::BoardObserved(board_snap("p1", 1, 1, 0, 1)),
        4.0,
    );
    assert_eq!(core.active_unified_alerts().len(), 3);

    // Adding a 4th lower-priority Done(s4) evicts oldest non-urgent Done(s3);
    // BOTH Blocked(s2) and BoardMention(p1) survive eviction!
    core.step_unified(
        NotifyEvent::SessionObserved(snap(4, "p1", SessionActivity::Done, 0)),
        5.0,
    );
    let unified = core.active_unified_alerts();
    assert_eq!(unified.len(), 3);
    assert!(
        unified
            .iter()
            .any(|a| a.target == AlertTarget::Session(2) && a.kind == NotifyAlertKind::Blocked),
        "Blocked session card must survive eviction"
    );
    assert!(
        unified.iter().any(|a| {
            a.target
                == AlertTarget::Board {
                    page_id: "p1".into(),
                }
                && a.kind == NotifyAlertKind::BoardMention
        }),
        "BoardMention card must survive eviction alongside Blocked"
    );
    assert!(
        !unified.iter().any(|a| a.target == AlertTarget::Session(3)),
        "oldest non-urgent Done(s3) should be evicted"
    );

    // 2. BoardMention(p2) evicts Done(s4), leaving Blocked(s2), BoardMention(p1), BoardMention(p2).
    // Verify legacy step() also observes session eviction cleanly.
    let legacy_fx = core.step(
        NotifyEvent::BoardObserved(board_snap("p2", 2, 1, 0, 1)),
        6.0,
    );
    assert!(
        legacy_fx
            .iter()
            .any(|e| matches!(e, NotifyEffect::SyncHud(items) if items.len() == 1 && items[0].session_id == 2)),
        "legacy step() must emit SyncHud when a board alert evicts a session card"
    );
    assert_eq!(core.active_alerts().len(), 1);
    assert_eq!(core.active_board_alerts().len(), 2);

    // 3. BoardRemoved("p1") cleans up p1 state & alert without touching p2 or session 2.
    let fx_rm = core.step_unified(NotifyEvent::BoardRemoved("p1".into()), 7.0);
    assert_eq!(core.board_unread("p1"), 0);
    assert_eq!(core.board_unread("p2"), 2);
    assert_eq!(core.active_board_alerts().len(), 1);
    assert_eq!(core.active_board_alerts()[0].page_id, "p2");
    assert_eq!(core.active_alerts().len(), 1);
    assert_eq!(core.active_alerts()[0].session_id, 2);
    assert!(fx_rm.contains(&NotifyAction::BoardBadgeChanged {
        page_id: "p1".into(),
        human_unread: 0,
        unpicked_count: 0,
    }));

    // 4. Exact virtual clock TTL expiration boundary: t - 1ms vs t.
    // Clear existing cards first.
    core.step_unified(NotifyEvent::Tick, 50.0);
    assert!(!core.has_active_alerts());

    let t0 = 100.0;
    core.step_unified(NotifyEvent::BoardObserved(board_snap("p3", 1, 1, 0, 1)), t0);
    assert_eq!(core.active_board_alerts().len(), 1);
    let expires_at = t0 + BOARD_MENTION_TTL_SECS;
    assert_eq!(core.active_board_alerts()[0].expires_at, expires_at);

    // At t - 1ms: still active, zero SyncHud removal.
    let fx_before = core.step_unified(NotifyEvent::Tick, expires_at - 0.001);
    assert_eq!(core.active_board_alerts().len(), 1);
    assert!(
        !fx_before
            .iter()
            .any(|a| matches!(a, NotifyAction::SyncHud(_)))
    );

    // At exact t: expired and SyncHud([]) emitted.
    let fx_at = core.step_unified(NotifyEvent::Tick, expires_at);
    assert!(core.active_board_alerts().is_empty());
    assert!(fx_at.contains(&NotifyAction::SyncHud(Vec::new())));
}
