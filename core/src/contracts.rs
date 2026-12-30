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
