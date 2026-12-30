use super::*;

#[test]
fn recovery_waits_for_exit_draining_and_the_decision_but_continues_on_cancel() {
    let coordinator = ExitCoordinator::default();
    assert!(!coordinator.is_pending());
    let request = coordinator.lock().begin(None, ["settings"]).unwrap();
    coordinator.while_idle(|| panic!("tray retirement raced the exit drain"));
    assert!(coordinator.is_pending());
    coordinator.lock().review(request.request_id, ["settings"]).unwrap();
    assert!(coordinator.is_pending());
    assert!(coordinator.lock().finish(request.request_id, false));
    let mut released = false;
    coordinator.while_idle(|| released = true);
    assert!(released);
    assert!(!coordinator.is_pending());
    coordinator.stop();
    assert!(coordinator.is_pending());
}

#[test]
fn only_one_exit_round_accepts_the_first_report_from_each_expected_window() {
    let mut state = ExitState::default();
    let request = state.begin(None, WRITERS).unwrap();
    let id = request.request_id;
    assert!(!request.retry);
    assert!(state.begin(None, WRITERS).is_none());
    assert!(!state.report(id, "main", true));
    assert!(!state.report(id + 1, "settings", true));
    assert!(state.report(id, "settings", false));
    assert!(!state.report(id, "settings", true));
    assert!(state.report(id, "tray-menu", true));
    assert!(!state.ready());
    assert!(state.report(id, "history", true));
    assert!(state.ready());
    assert_eq!(state.review(id, WRITERS).unwrap(), ["settings"]);
    assert!(state.begin(None, WRITERS).is_none());
    assert!(!state.report(id, "settings", true));
}

#[test]
fn retry_refreshes_the_request_and_cancel_allows_a_fresh_attempt() {
    let mut state = ExitState::default();
    let first = state.begin(None, ["tray-menu"]).unwrap().request_id;
    assert!(!state.ready());
    assert_eq!(state.review(first, ["tray-menu"]).unwrap(), ["tray-menu"]);
    let retry = state.begin(Some(first), ["tray-menu", "history"]).unwrap();
    assert!(retry.retry);
    assert!(retry.request_id > first);
    assert!(!state.report(first, "tray-menu", true));
    assert!(!state.finish(first, true));
    assert!(state.report(retry.request_id, "tray-menu", true));
    assert!(state.report(retry.request_id, "history", false));
    assert_eq!(
        state.review(retry.request_id, WRITERS).unwrap(),
        ["settings", "history"]
    );
    assert!(state.finish(retry.request_id, false));
    assert!(!state.finish(retry.request_id, true));
    let fresh = state.begin(None, []).unwrap();
    assert!(!fresh.retry);
    assert!(fresh.request_id > retry.request_id);
    assert!(state.ready());
    assert!(state.review(fresh.request_id, []).unwrap().is_empty());
    assert!(state.finish(fresh.request_id, true));
    assert!(state.begin(None, WRITERS).is_none());
}

#[test]
fn history_edits_remain_available_until_retry_cancel_or_shutdown() {
    let exit = ExitCoordinator::default();
    assert!(!exit.holds_writers());
    let id = exit.lock().begin(None, ["history"]).unwrap().request_id;
    assert!(exit.holds_writers());
    assert_eq!(exit.lock().review(id, ["history"]).unwrap(), ["history"]);
    assert!(exit.holds_writers());
    let retry = exit.lock().begin(Some(id), ["history"]).unwrap().request_id;
    assert!(exit.holds_writers());
    assert!(exit.lock().review(retry, ["history"]).is_some());
    assert!(exit.lock().finish(retry, false));
    assert!(!exit.holds_writers());
    assert!(exit.lock().begin(None, ["history"]).is_some());
    exit.stop();
    assert!(!exit.holds_writers());
}

#[test]
fn settings_not_created_still_waits_for_the_hidden_tray() {
    let mut state = ExitState::default();
    let id = state.begin(None, ["tray-menu"]).unwrap().request_id;
    assert!(!state.report(id, "settings", true));
    assert!(!state.ready());
    assert!(state.report(id, "tray-menu", true));
    assert!(state.ready());
    assert!(state.review(id, ["tray-menu"]).unwrap().is_empty());
    assert!(state.finish(id, true));
}

#[test]
fn shutdown_preempts_waits_and_in_flight_decisions() {
    for deciding in [true, false] {
        let mut state = ExitState::default();
        let id = state.begin(None, WRITERS).unwrap().request_id;
        if deciding {
            assert!(state.review(id, WRITERS).is_some());
        }
        state.stop();
        assert!(state.ready());
        assert!(state.review(id, WRITERS).is_none());
        assert!(!state.report(id, "tray-menu", true));
        assert!(!state.finish(id, false));
        assert!(state.begin(Some(id), WRITERS).is_none());
        assert!(state.begin(None, WRITERS).is_none());
    }
}

#[test]
fn only_the_explicit_localized_discard_button_allows_an_unsaved_exit() {
    for locale in ["zh-CN", "zh-Hant", "ru-RU", "en-US"] {
        let prompt = prompt(locale);
        let message = prompt.message(&["tray-menu", "history"]);
        assert!(!message.contains(prompt.names[0]));
        assert!(message.contains(prompt.names[1]));
        assert!(message.contains(prompt.names[2]));
        assert_eq!(prompt.choice(Some(prompt.retry)), Choice::Retry);
        assert_eq!(prompt.choice(Some(prompt.discard)), Choice::Discard);
        assert_eq!(prompt.choice(Some(prompt.cancel)), Choice::Cancel);
        assert_eq!(prompt.choice(Some("")), Choice::Cancel);
        assert_eq!(prompt.choice(None), Choice::Cancel);
    }
}

#[tokio::test(start_paused = true)]
async fn one_deadline_bounds_all_missing_windows_and_late_replies_do_not_close() {
    let coordinator = ExitCoordinator::default();
    let request = coordinator.lock().begin(None, WRITERS).unwrap();
    let id = request.request_id;
    coordinator.report(id, "settings", true);
    let start = tokio::time::Instant::now();
    coordinator.wait().await;
    assert_eq!(start.elapsed(), WAIT);
    assert_eq!(
        coordinator.lock().review(id, WRITERS).unwrap(),
        ["tray-menu", "history"]
    );
    assert!(!coordinator.lock().report(id, "history", true));
}

#[tokio::test(start_paused = true)]
async fn last_report_wakes_the_waiter_without_waiting_for_timeout() {
    let coordinator = ExitCoordinator::default();
    let id = coordinator
        .lock()
        .begin(None, ["history"])
        .unwrap()
        .request_id;
    let start = tokio::time::Instant::now();
    tokio::join!(coordinator.wait(), async {
        tokio::time::sleep(Duration::from_millis(10)).await;
        coordinator.report(id, "history", true);
    });
    assert!(start.elapsed() < WAIT);
    assert!(coordinator
        .lock()
        .review(id, ["history"])
        .unwrap()
        .is_empty());
}

#[test]
fn only_the_current_saved_exit_round_can_dispatch_a_manual_install() {
    let mut state = ExitState::default();
    let id = state.begin(None, ["settings"]).unwrap().request_id;
    assert!(!state.authorized(id));
    assert!(state.report(id, "settings", false));
    assert_eq!(state.review(id, WRITERS).unwrap(), WRITERS);
    assert!(state.finish(id, false)); // cancelled from the prompt
    assert!(!state.authorized(id));
    let fresh = state.begin(None, ["settings"]).unwrap().request_id;
    assert!(state.report(fresh, "settings", true));
    assert!(state.review(fresh, ["settings"]).unwrap().is_empty());
    assert!(!state.authorized(id));
    assert!(state.authorized(fresh));
    state.stop(); // system shutdown preempts the install
    assert!(!state.authorized(fresh));
    assert!(!state.finish(fresh, false));
}
