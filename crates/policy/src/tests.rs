use super::{Decision::*, *};

fn pulse_wait(p: &mut Policy, epoch: u64, start: u64, file: u64) -> Decision {
    p.begin(start, epoch);
    p.probe(start + 2000, Some(1960), file, false);
    p.probe(start + 3000, Some(1960), file, false);
    p.tick(start + 3000, 0, 0)
}

#[test]
fn pulse_restores_once_at_settlement_without_a_wake_hint() {
    let mut p = Policy::new(Mode::Pulse, 2048);
    assert_eq!(pulse_wait(&mut p, 1, 0, 1350), Inflate(832));
    assert_eq!(p.tick(3750, 832, 815), Hold("inflating"));
    assert_eq!(p.tick(4000, 832, 816), Restore("settled"));
    assert_eq!(p.tick(4250, 0, 0), Hold("spent"));
    p.begin(4500, 2);
    assert_eq!(p.tick(4750, 0, 0), Hold("spent"));
    assert!(!p.end(2));
    assert_eq!(pulse_wait(&mut p, 3, 6000, 1350), Inflate(832));
}

#[test]
fn interrupted_pulse_skips_exactly_one_new_wait() {
    let mut p = Policy::new(Mode::Pulse, 2048);
    assert_eq!(pulse_wait(&mut p, 1, 0, 1350), Inflate(832));
    assert!(p.end(1));
    assert!(!p.arrive());
    p.exit(5000);
    assert_eq!(pulse_wait(&mut p, 2, 6000, 1350), Hold("spent"));
    assert!(!p.end(2));
    assert_eq!(pulse_wait(&mut p, 3, 11000, 1350), Inflate(832));
}

#[test]
fn pulse_keeps_cache_veto_and_aborts_unsafe_reclaim() {
    let mut p = Policy::new(Mode::Pulse, 2048);
    assert_eq!(pulse_wait(&mut p, 1, 0, 300), Hold("free_headroom"));
    assert!(!p.end(1));
    assert_eq!(pulse_wait(&mut p, 2, 5000, 1350), Inflate(832));
    p.probe(8700, None, 0, true);
    assert_eq!(p.tick(8750, 832, 832), Restore("missing_or_busy"));
    assert!(!p.end(2));
    assert_eq!(pulse_wait(&mut p, 3, 10000, 1350), Inflate(832));
    assert_eq!(p.tick(13750, 896, 896), Restore("unexpected_size"));
}

#[test]
fn tuning_never_relaxes_m3_bounds() {
    assert_eq!(Limits::new(1024, 3000), Ok(Limits::M3));
    for (cap, idle) in [
        (64, 5000),
        (700, 6000),
        (1088, 5000),
        (832, 2999),
        (832, 30000),
    ] {
        assert!(Limits::new(cap, idle).is_err());
    }
}

#[test]
fn adaptive_limits_preserve_the_reserve_and_check_the_actual_cap() {
    for (cap, idle, available, file, expected) in [
        (832, 5000, 1960, 1370, Inflate(832)),
        (704, 6000, 1960, 1370, Inflate(704)),
        (832, 5000, 1100, 800, Inflate(704)),
        (704, 6000, 1960, 1256, Hold("free_headroom")),
        (832, 5000, 450, 300, Hold("reserve")),
    ] {
        let mut p = Policy::adaptive(2048, Limits::new(cap, idle).unwrap());
        p.begin(0, 1);
        for t in (1000..=idle).step_by(1000) {
            p.probe(t, Some(available), file, false);
        }
        assert_eq!(p.tick(idle - 1, 0, 0), Hold("cooling"));
        assert_eq!(p.tick(idle, 0, 0), expected);
        assert_eq!(p.arrive(), matches!(expected, Inflate(_)));
        assert_eq!(p.tick(idle + 250, 0, 0), Hold("unlabelled"));
    }
}

#[test]
fn short_or_interrupted_wait_never_inflates() {
    let mut p = Policy::adaptive(2048, Limits::new(832, 5000).unwrap());
    p.begin(0, 1);
    p.probe(2000, Some(1960), 1370, false);
    p.probe(3000, Some(1960), 1370, false);
    assert_eq!(p.tick(3600, 0, 0), Hold("cooling"));
    assert!(!p.end(1));
    p.begin(4000, 2);
    p.probe(7000, Some(1960), 1370, true);
    p.probe(8000, Some(1960), 1370, false);
    p.probe(9000, Some(1960), 1370, false);
    assert_eq!(p.tick(9000, 0, 0), Hold("cooling"));
    assert!(!p.arrive());
}

#[test]
fn adaptive_needs_consistent_cache_pressure() {
    for (first, second, expected) in [
        (285, 285, Decision::Hold("free_headroom")),
        (285, 1344, Decision::Hold("free_headroom")),
        (1344, 285, Decision::Hold("free_headroom")),
        (1344, 1344, Decision::Inflate(1024)),
    ] {
        let mut p = Policy::new(Mode::Adaptive, 2048);
        p.begin(0, 1);
        p.probe(1000, Some(1960), first, false);
        p.probe(2000, Some(1960), second, false);
        assert_eq!(p.tick(3000, 0, 0), expected);
    }
}

#[test]
fn bounded_quantized_targets() {
    for (ram, avail, expected) in [
        (2048, 1100, 704),
        (2048, 450, 0),
        (512, 4096, 0),
        (896, 8192, 128),
        (2048, 511, 0),
        (2048, 512, 128),
        (2048, u64::MAX, 1024),
        (0, 0, 0),
    ] {
        assert_eq!(target(ram, avail), expected);
    }
}

fn ready(mode: Mode) -> Policy {
    let mut p = Policy::new(mode, 2048);
    p.exit(0);
    p.begin(0, 4);
    p.probe(1000, Some(1100), 0, false);
    p.probe(2000, Some(1900), 0, false);
    p
}

#[test]
fn cooling_uses_lower_of_two_probes_and_no_stacking() {
    let mut p = ready(Mode::Declared);
    assert_eq!(p.tick(2999, 0, 0), Hold("cooling"));
    assert_eq!(p.tick(3000, 0, 0), Inflate(704));
    p.begin(3100, 4);
    p.begin(3200, 5);
    assert!(!p.end(4));
    assert_eq!(p.tick(3250, 704, 688), Hold("reduced"));
    assert_eq!(p.tick(3500, 704, 704), Hold("reduced"));
    assert!(p.end(5));
    assert!(!p.end(5));
    assert_eq!(p.tick(3600, 0, 0), Hold("unlabelled"));
}

#[test]
fn timer_ignores_waits_observer_never_writes_shadow_only_logs() {
    let mut p = Policy::new(Mode::Timer, 2048);
    p.begin(0, 1);
    assert_eq!(p.tick(3000, 0, 0), Hold("no_exit"));
    let mut p = ready(Mode::Timer);
    assert_eq!(p.tick(3000, 0, 0), Inflate(704));
    assert!(!p.end(4));
    assert!(p.arrive());
    assert_eq!(ready(Mode::Observe).tick(3000, 0, 0), Hold("observe"));
    let mut p = ready(Mode::Shadow);
    assert_eq!(p.tick(3000, 0, 0), WouldInflate(704));
    assert_eq!(p.tick(3100, 0, 0), Hold("spent"));
    assert!(!p.arrive());
}

#[test]
fn stale_probes_worker_veto_pressure_and_expiry() {
    for (avail, busy) in [(None, false), (Some(191), false), (Some(1100), true)] {
        let mut p = ready(Mode::Declared);
        p.probe(2500, avail, 0, busy);
        assert_eq!(p.tick(3000, 0, 0), Hold("missing_or_busy"));
        p.probe(3000, Some(1800), 0, false);
        p.probe(4000, Some(1800), 0, false);
        assert_eq!(p.tick(4500, 0, 0), Hold("cooling"));
        assert_eq!(p.tick(5500, 0, 0), Inflate(1024));
        p.probe(5600, avail, 0, busy);
        assert_eq!(p.tick(5600, 1024, 100), Restore("missing_or_busy"));
    }
    let mut p = ready(Mode::Declared);
    assert_eq!(p.tick(4001, 0, 0), Hold("stale"));
    let mut p = ready(Mode::Declared);
    p.tick(3000, 0, 0);
    p.begin(29000, 4);
    assert_eq!(p.tick(30000, 704, 704), Restore("expired"));
    assert!(!p.arrive());
}

#[test]
fn unsolicited_deflation_stall_deadline_and_arrival_mid_patch() {
    for (requested, actual) in [(0, 500), (704, 500), (704, 800)] {
        let mut p = ready(Mode::Declared);
        p.tick(3000, 0, 0);
        p.tick(3250, 704, 704);
        assert_eq!(p.tick(3500, requested, actual), Restore("unexpected_size"));
        assert_eq!(p.tick(3750, 0, 0), Hold("spent"));
    }
    let mut p = ready(Mode::Declared);
    p.tick(3000, 0, 0);
    p.probe(4000, Some(990), 0, false);
    assert_eq!(p.tick(5000, 704, 0), Restore("stall"));
    let mut p = ready(Mode::Declared);
    p.tick(3000, 0, 0);
    for i in 1..=5 {
        p.probe(3000 + i * 1000, Some(990), 0, false);
        assert_eq!(p.tick(3000 + i * 1000, 704, i * 10), Hold("inflating"));
    }
    assert_eq!(p.tick(8001, 704, 70), Restore("timeout"));
    let mut p = ready(Mode::Declared);
    p.tick(3000, 0, 0);
    assert!(p.arrive());
    assert_eq!(p.tick(3200, 704, 12), Hold("unlabelled"));
    assert!(!p.arrive());
}

#[test]
fn restart_without_history_never_assumes_ownership() {
    let mut p = ready(Mode::Declared);
    assert_eq!(p.tick(3000, 704, 704), Hold("not_zero"));
    assert_eq!(p.tick(3250, 0, 0), Hold("spent"));
    let mut p = Policy::new(Mode::Declared, 2048);
    assert_eq!(p.tick(3000, 704, 704), Hold("unlabelled"));
}
