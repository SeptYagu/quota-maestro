# Test Suite Cleanup Plan (`chore/test-suite-cleanup`)

**Base commit:** `5ed09ee` (`main`, post-`v1.12.3` + tray multi-monitor placement commits)  
**Goal:** Fix buggy/tautological tests (and one `ru-RU` DSH bridge mismatch surfaced by the audit), remove dead `#[cfg(test)]`-only stubs and Option A migration leftovers, and trim redundant/overlapping tests across Vitest, Rust, Node, and PowerShell scripts without losing behavioral coverage.

---

## Scope, Non-Goals, and Hard Guardrails

### Non-Goals
- Do **not** bump any app version fields (`package.json`, `Cargo.toml`, `tauri.conf.json`, `release-channel.json`, `src/version.ts`) or touch release tags.
- Do **not** change production behavior except for the explicit `ru-RU` DSH bridge allowlist bug in Workstream 1.1 and the dead-code cleanup explicitly listed in Workstreams 1 & 2 (`#[cfg(test)]` stubs, `--sample`, `--check-successor`, `Assert-MigrationCutoverOrder`, `kind = "migration"`).
- Do **not** remove coverage of any distinct behavioral invariant — whenever merging tests, preserve every unique assertion.

### Hard Guardrails — DO NOT DELETE
1. **Active child-process fixtures spawned via `std::env::current_exe()`:**
   - `codex::client::transport_tests::process_tests::reader_process_fixture` (`#[ignore]` in `src-tauri/src/codex/client/transport_tests.rs:245-302`) — invoked by 6 active Windows process lifecycle tests.
   - `portable_updater::tests::child_sees_updated_bridges_before_restart` (`src-tauri/src/bin/portable_updater.rs:560-570`) and `child_holds_update_lock` (`src-tauri/src/bin/portable_updater.rs:844-866`) — invoked by active bridge-rollback and cross-process lock tests.
   - `config::tests::runtime_root_child_fixture` (`src-tauri/src/config.rs:1053-1066`) — invoked by `main_and_bridges_share_the_isolated_runtime_root` (`config.rs:1069`). Keep both or rename both together; **never** delete only the child fixture.
2. **All 6 CI PowerShell scripts wired in `.github/workflows/ci.yml`:**
   - `scripts/Test-MsiUpgradeIdentity.ps1`
   - `scripts/Test-TauriRelease.ps1` (tighten only; keep script and negative checks)
   - `scripts/Test-ReleaseDraftPolicy.ps1` (tighten only; keep script)
   - `scripts/Test-PortableUpdateRetention.ps1`
   - `scripts/Test-ClaudeRenewProcessTree.ps1`
   - `scripts/Test-StartupSingleInstance.ps1`
3. **`scripts/Test-LegacyDiscovery.ps1` default `Legacy` mode & `src-tauri/crates/release-verifier/src/legacy_discovery.rs`:**
   - Keep `Legacy` mode (`--check-legacy-discovery`) so post-release `RELEASING.md` verification (`./scripts/Test-LegacyDiscovery.ps1 -ExpectedVersion <version>`) keeps working for `v1.11.2` legacy clients. Only remove the retired Option A `Cutover` mode / `--check-successor` / `--sample`.
4. **Recent upstream `tray.rs` tests (`63523a3`, `5ed09ee`):**
   - Keep `a_popup_without_a_tray_icon_rect_still_lands_inside_the_work_area`, `tray_menu_uses_the_icon_monitor_after_the_cursor_crosses_the_seam`, and `an_offscreen_icon_rect_falls_back_to_the_cursor_on_a_negative_coordinate_monitor`.
5. **Opt-in live/native `#[ignore]` smoke tests:** Keep all 8 live/diagnostic `#[ignore]` Rust tests (they compile against current APIs and serve as manual verification harnesses).

---

## Workstream 1 — Buggy / Tautological Tests, Dead Stubs, and `ru-RU` DSH Mismatch

### 1.1 Fix `ru-RU` DSH bridge pause allowlist mismatch (real bug)
- **Files:**
  - `integrations/dsh-bridge/index.js` (line 13)
  - `integrations/dsh-bridge/README.md` (line 122)
  - `integrations/dsh-bridge/test/bridge.test.js` (line 192)
- **Why:** `src-tauri/src/dsh_control.rs:84` sends `pause_control::pause_message_for_language(&current.language)`, which returns `"Пауза"` (`pause_control/mod.rs:40,46`) when `language == "ru-RU"`. However, `integrations/dsh-bridge/index.js:13` restricts `PAUSE_TEXTS` to `new Set(['Pause', '暂停', '暫停'])`, causing Russian DSH auto-pauses to fail with HTTP 400. Note `src-tauri/src/dsh/setup.rs` hashes these files dynamically via `include_str!` / `package_fingerprint()`.
- **Change:**
  - Add `'Пауза'` to `PAUSE_TEXTS` in `integrations/dsh-bridge/index.js:13`.
  - Update the protocol type doc in `integrations/dsh-bridge/README.md:122` to `'Pause' | '暂停' | '暫停' | 'Пауза'`.
  - Add `'Пауза'` to the allowlist loop in `integrations/dsh-bridge/test/bridge.test.js:192`.

### 1.2 Fix tautological / buggy tests that pass unconditionally
1. **`src/components/OverlayView.test.tsx` (lines 118–119):**
   - **Why:** Line 119 asserts `expect(screen.queryByRole('img', { name: current })).toBeNull()`, but the provider logo is `<button className="overlay-provider">` containing `<svg aria-hidden="true">` (queried as `role="button"` on line 103). There is never a `role="img"`, so hiding the logo is never actually asserted.
   - **Change:** Replace line 119 with `expect(container.querySelector('.overlay-provider')).toBeNull()`.

2. **`src-tauri/src/commands/providers.rs` (lines 806–834):**
   - **Why:** `pause_message_uses_english_when_selected` and `pause_message_uses_traditional_chinese_when_selected` set `settings.language` and then immediately hardcode `settings.auto_pause_five_hour_message` and `settings.auto_pause_weekly_message` to `"Pause"` / `"暫停"`. Because `pause_message::effective_message` returns any non-empty custom message verbatim regardless of `language`, `settings.language` has zero effect in these tests.
   - **Change:** Clear `auto_pause_five_hour_message` / `auto_pause_weekly_message` (set to `""`) so `settings.language` actually drives the default message fallback (and verify the exact expected localized fallback string, including `ru-RU` if desired), **or** delete them if redundant with `config.rs:1517` + `pause_message.rs:77`. Fixing them to leave the custom message empty is preferred so wiring is genuinely verified end-to-end.

3. **`src-tauri/src/audio.rs` (lines 210, 315–324, 381–389):**
   - **Why:** `stopping_previews_does_not_remove_notification_jobs` calls `queue.clear_previews()`, a `#[cfg(test)]`-only helper that simply runs `self.previews.clear()`. Production `AudioCommand::StopPreview(playback_id)` (`audio.rs:315-324`) never calls `clear_previews()`; it filters `queue.previews.retain(...)` by `playback_id`.
   - **Change:** Extract the real `StopPreview` queue-filtering logic (handling both `None` and `Some(playback_id)`) into a method on `PlaybackQueue` (e.g., `stop_previews(&mut self, playback_id: Option<&str>)`), call it from `AudioCommand::StopPreview`, remove `#[cfg(test)] fn clear_previews`, and update `stopping_previews_does_not_remove_notification_jobs` to test both `None` (clears all previews, keeps notifications) and `Some(id)` (removes only matching preview, keeps other previews and notifications).

4. **`src-tauri/src/codex/burn_rate/weighted.rs` (lines 475–483):**
   - **Why:** Inside `malformed_optional_metadata_is_repaired_without_losing_history`, the comment says `// A malformed ceiling next to a valid bound is cleared on repair.`, yet the JSON passes `"idleRateCeiling": 10.0` (a valid positive finite number) and asserts `!metadata.normalize(&state)` and `Some(10.0)`. Numeric invalid-ceiling repair (`!value.is_finite() || value <= 0.0` at lines 154–159) is never tested.
   - **Change:** Keep the valid `10.0` assertion (with an accurate comment) **and** add cases with `"idleRateCeiling": 0.0` and `"idleRateCeiling": -1.0` asserting `metadata.normalize(&state) == true` and `metadata.idle_rate_ceiling == None`.

5. **`src-tauri/src/pause_control/transport.rs` (lines 1080–1085):**
   - **Why:** `the_caller_identities_reject_a_malformed_environment_value` calls `candidate_caller_thread_ids()` against the real process environment without setting `CODEX_THREAD_ID`. In CI (where unset), the `for` loop executes 0 times and passes vacuously.
   - **Change:** Extract a pure helper (e.g., `parse_caller_thread_id_env(value: Option<&str>) -> Option<String>`) used by `candidate_caller_thread_ids()`, and assert directly on malformed values (e.g., `""`, `"../bad"`, `"not a uuid"`, whitespace-padded/overlong strings) vs a valid thread ID.

6. **`src-tauri/src/commands/settings.rs` (lines 798–801):**
   - **Why:** Inside `a_show_percentage_grid_patch_survives_the_persistence_chain`, lines 800–801 manually call `state.settings_revision.fetch_add(1, Ordering::SeqCst)` and assert `== 1` — testing `AtomicU64` instead of production code.
   - **Change:** Delete lines 798–801 (and consolidate the test as part of Workstream 4).

### 1.3 Delete dead `#[cfg(test)]`-only stubs and their obsolete tests
1. **`src-tauri/src/codex/client.rs` (stub lines 150–183; 7 tests lines 753–908):**
   - **Tests:** `valid_cached_executable_does_not_repeat_discovery`, `absent_or_missing_cached_executable_is_rediscovered`, `missing_replacement_leaves_cache_empty_for_later_polls`, `executable_disappearing_during_spawn_is_retried_with_replacement`, `spawn_time_disappearance_without_replacement_clears_cache`, `spawn_retries_once_and_clears_a_second_missing_path`, `unrelated_spawn_errors_are_not_retried`.
   - **Why:** Production `AttemptSource::attempt` (`client.rs:194-275`) implements its own inline retry loop and never calls `spawn_with_recovery`; the two have diverged (`spawn_with_recovery` clears `exe_path` on the 2nd `NotFound` at L171, whereas production does not at L257).
   - **Change:** Delete `spawn_with_recovery` and all 7 tests. (Keep the parsing tests at lines 910–1054.)

2. **`src-tauri/src/pause_control/mod.rs` (stub lines 124–128; 5 tests + 3 lines at 1275–1340):**
   - **Tests:** `a_five_hour_pause_does_not_delegate_unverified_resume_scheduling`, `a_partial_minute_reset_still_requests_pause_only`, `an_unusable_reset_time_falls_back_to_the_plain_pause`, `weekly_wins_over_the_five_hour_window`, `a_weekly_trigger_alone_uses_the_plain_pause`, plus lines 1338–1340 in `pause_message_matches_overlay_display_language`.
   - **Why:** Obsolete auto-resume leftovers calling `#[cfg(test)] pub fn pause_message` which ignores `_triggers` and `_observed_at`. Production prompt rendering lives in `src-tauri/src/pause_message.rs` and `deliver_batch` (`pause_control/mod.rs:889-905`).
   - **Change:** Delete `#[cfg(test)] pub fn pause_message`, the 5 tests (`1275–1334`), and lines `1338–1340`. Keep lines `1341–1352` testing `pause_message_for_locale` / `pause_message_for_language` / `resume_message_for_locale` / `resume_message_for_language`.

3. **`src-tauri/src/commands/providers.rs` (lines 1958–1970):**
   - **Test:** `legacy_auto_resume_field_is_ignored_on_load_and_rejected_in_patches`.
   - **Why:** `autoResumeAfterQuotaReset` exists nowhere else; unknown-field load tolerance and `#[serde(deny_unknown_fields)]` patch rejection are already covered in `config.rs:1018` and `commands/settings.rs:536,838`.
   - **Change:** Delete.

4. **`src-tauri/src/dsh/transport_tests.rs` (lines 417–453) & `src-tauri/src/dsh/mod.rs` (lines 399–416):**
   - **Test:** `companion_uses_bearer_and_record_rotation_invalidates_the_binding`.
   - **Why:** Tests an important security invariant (token rotation invalidates binding), but installs the bridge via `#[cfg(test)]`-only `dsh::install_bridge` instead of production `Manager::prepare_bridge_in_directory` + `installation().await.install(...)`.
   - **Change:** Update the test to use the production installation API and remove `#[cfg(test)] install_bridge` from `dsh/mod.rs` (if no other test calls it).

### 1.4 Small hygiene & accuracy fixes
- `src-tauri/crates/legacy-msi-owner/src/lib.rs:525-531`: Rename `only_the_legacy_executable_is_considered` (e.g., `known_msi_executables_are_matched`) and add assertions for `"QuotaMaestro.exe"` and `"SHORT~1.EXE|QuotaMaestro.exe"` to match production `legacy_file_name` (L113–117).
- `src-tauri/src/dsh/setup.rs:836`: Remove tautological `assert_eq!(package_fingerprint(), package_fingerprint());` (keep L835 and L837).
- `src-tauri/src/antigravity/install.rs:300-328`: Make `repair_if_needed_rewrites_legacy_quoted_commands` safe when `%TEMP%` contains spaces and 8.3 short names are disabled (guard the `!contains('"')` assertion on `is_unquoted_safe` or verify `resolve_command_target` cleanly).
- `src-tauri/src/commands/mod.rs:547,576`: Add `"ru"` / `"ru-RU"` cases to `test_match_supported_locale` and `test_resolve_locale_explicit`.
- `src-tauri/src/dock.rs:1569,1605` & `src-tauri/src/config.rs:1503`: Clean up temp directories created via `ConfigManager::with_runtime_dir` before returning.
- `src/components/SettingsView.test.tsx:127-131`: Rename `'keeps reminder preferences and explicit null paths separate'` to reflect what it tests (notification preference isolation), or add a `null` path assertion.
- `src/components/HistoryView.test.tsx:220-224`: In `'reports a failed load with a retry'`, assert the `Retry` button is rendered and clicking it retries the load and recovers.
- `src/App.test.tsx:508-518`: Suppress expected `console.error` (matching line 247) so Vitest runs cleanly with zero stderr noise.
- `src/hooks/useDisplayState.test.ts:4`: Remove unused `export` on `fixture`.

---

## Workstream 2 — Option A Migration Leftovers & Stale Scripts

Per `docs/data-root-decision.md`, `%LOCALAPPDATA%\CodexUsageOverlay`, `com.codex.usage.overlay`, and the legacy MSI `UpgradeCode` are permanently retained on `SeptYagu/quota-maestro`.

1. **`src-tauri/crates/release-verifier/src/main.rs`:**
   - Delete dead `--sample` / `verify_sample` (lines 209–222, 232–235) and its test `historical_sample_path_still_verifies_bytes_and_signed_version` (lines 417–449).
   - Delete dead `--check-successor` / `verify_successor` (lines 137–151, 241–245) and update the CLI usage string (line 246).
   - **Keep** `verify_release`, `--check-legacy-discovery` / `legacy_discovery.rs`, and the 5 core `verify_release` tests (lines 275–415).
   - Bonus hardening: in `signed_release_must_bind_every_platform_to_the_expected_repository_and_tag` (L332–415), ensure `>= 1.12.2` branded `QuotaMaestro_*` filenames are also exercised (or add a small companion check).

2. **`scripts/ReleaseDraftPolicy.ps1` & `scripts/Test-ReleaseDraftPolicy.ps1`:**
   - Remove `Assert-MigrationCutoverOrder` (`scripts/ReleaseDraftPolicy.ps1:25-46`).
   - Remove its test cases (`scripts/Test-ReleaseDraftPolicy.ps1:34-40`).
   - Keep `Assert-LegacyReleaseChannel` and all draft/provenance/tag/upload checks.

3. **`scripts/Test-LegacyDiscovery.ps1`:**
   - Remove the dead `Cutover` parameter set and code paths (lines 4–6, 18–30, 52–61).
   - **Keep** default `Legacy` mode (`Test-RepositoryDiscovery 'SeptYagu/codex-usage-overlay' '1.11.2'` and `Test-RepositoryDiscovery 'SeptYagu/quota-maestro' $ExpectedVersion`) so `RELEASING.md:59` stays intact.

4. **`src-tauri/release_channel.rs` & `src-tauri/src/update_channel.rs` & `RELEASING.md`:**
   - In `src-tauri/release_channel.rs`: remove the retired `Some("migration")` branch (lines 30–31) and lines 46–54 of `release_contract_binds_version_kind_and_exact_destination`, keeping `kind == "legacy"`, version/field validation, and invalid-repository rejection (move the invalid-repository loop so it tests `valid_repository` directly or against `kind == "legacy"`).
   - In `src-tauri/src/update_channel.rs:163-177`: reframe `alternate_build_channel_keeps_stable_and_preview_on_one_repository` (keep the invalid-repository validation assertions on L172–176).
   - In `RELEASING.md:57`: remove the clause `, and migration requires a distinct repository` so docs match `release_channel.rs`.

5. **`scripts/Test-TauriRelease.ps1` (lines 133–191):**
   - Move the two real `Merge-TauriRelease.ps1` negative checks (`Unexpected download URL` and `Manifest signature does not match`, currently at lines 175–190) into the main merge test block (lines 133–157) using a generic alternate repository (e.g. `example/other-repo`) rather than the historical `v1.11.2` bridge framing.
   - Delete the obsolete `SeptYagu/codex-usage-overlay` bridge-packaging block (lines 159–174).

6. **Delete 2 stale/diverged manual scripts & update docs:**
   - Delete `scripts/Test-DshDesktopSetup.ps1` (diverged from `src-tauri/src/dsh/setup.rs`: invokes `dsh.cmd --offline`, whereas production uses `DeepSeek Harness.exe` + `ELECTRON_RUN_AS_NODE=1` without `--offline` and is already covered by `#[ignore]` `dsh::setup::tests::official_desktop_cli_installs_locked_embedded_package_in_isolated_home`). Update `docs/dsh-subscription.md:63-72` to point to `cargo test --manifest-path src-tauri/Cargo.toml official_desktop_cli_installs_locked_embedded_package_in_isolated_home -- --ignored`.
   - Delete `scripts/Test-CodexAppServerTurnLifecycle.cjs` (external upstream `codex app-server` `turn/start` probe; tests zero production code, and `docs/codex-weekly-quota-activation-plan.md` commits Codex weekly activation to the desktop bridge). Update `docs/implementation-plan.md:53-57` (and check `docs/weekly-reset-target-session-message-requirements.md` for any links) to remove dead script links while preserving historical notes.

---

## Workstream 3 — Frontend Test Cleanup & Deduplication (Vitest)

Clean up obsolete assertions, multi-locale matrix bloat (since `src/i18n.test.ts` already enforces key parity across `en-US`, `zh-CN`, `zh-Hant`, and `ru-RU`), and misplaced cross-file tests:

1. **Remove obsolete assertions for nonexistent UI/commands:**
   - `src/components/DshConnection.test.tsx:74,76`: remove assertions for nonexistent `'DSH bridge instance'` and `/Desktop: install and enable/`.
   - `src/components/DshConnection.test.tsx:167`: remove `'dsh_pause'` (not a registered Tauri command).
   - `src/App.test.tsx:399-407`: remove assertions for nonexistent `get_last_usage` and `usage_updated` (keep or fold `monitor_updated`-before-`get_monitor_snapshots` with L317).

2. **Trim redundant multi-locale and layout matrix expansions:**
   - `src/components/OverlayView.test.tsx`:
     - Lines 474–501: run the 16-combination visibility matrix once in `en-US` (2 tests: `grouped` and `stacks`) instead of 3 locales (saves 4 tests / 64 rerenders).
     - Lines 503–523: collapse the 3-locale × 4-edge Weekly-only pill matrix (12 tests) to 1–2 focused `en-US` tests (horizontal + vertical edge) checking `showFiveHourQuota: false` (saves 10–11 tests).
     - Lines 71–184: move layout-independent tests (`preserves credit state`, `renders missing quotas`, `opens the native menu once`, and provider logo order) out of `describe.each(['grouped', 'stacks'])`, keeping a single grouped divider-count check (saves ~10 tests).
     - Lines 436–440 vs 549–563: deduplicate `start_dragging` assertion.
   - `src/components/ProtectionStatus.test.tsx`:
     - Collapse the 4 `it.each(['en-US', 'zh-CN', 'zh-Hant'])` blocks (lines 55–66, 95–110, 112–124, 224–232) to single `en-US` tests (saves 8 tests).
     - Delete lines 213–221 (`renders localized status in %s`, duplicates L89/L172 + `i18n.test.ts`, saves 3 tests).
     - Merge `'displays error when resume fails because quota is still low'` (lines 199–212) into the `it.each` at lines 40–54.
   - `src/components/DshConnection.test.tsx`:
     - Delete lines 379–394 (`DSH translations in %s` manual key loop; duplicates `i18n.test.ts` while omitting `ru-RU`, saves 3 tests).
     - Deduplicate `'discovering'` (line 87 vs lines 67–73) and trim `canBind` transitional phases (lines 260–269) to 2 representative cases (`'connecting'` + `'error'`).
   - `src/components/SettingsView.test.tsx`:
     - Delete lines 154–158 (`keeps all provider tabs in %s`, duplicates L80/L85 + `i18n.test.ts`, saves 3 tests).
     - Merge lines 429–433 (`shows the saved choice`) into lines 418–427.
   - `src/components/TrayMenuView.test.tsx`:
     - Delete lines 124–136 (full-render clamping duplicates already unit-tested at L73–84 and wired at L111–122).

3. **Fix misplaced / cross-file duplicate tests:**
   - `src/providerSettings.test.ts:49-63`: move unique multi-provider slot retention & `sourceGeneration` assertions into `src/hooks/useProviderMonitors.test.ts`, and delete L49–63 from `providerSettings.test.ts`.
   - `src/components/CodexOptions.test.tsx:11-16`: remove `<BurnRateOptions>` (already tested in `BurnRateOptions.test.tsx`); keep only `CodexOptions` assertions.
   - `src/App.test.tsx`:
     - Delete lines 132–150 (`autoEdgeHide` / `mousePassthrough` generic patch duplicates already covered by L98–108, L205–232).
     - Move `SoundPicker` happy-path test (lines 163–186) into `src/components/SoundPicker.test.tsx`.
     - Move `SettingsView`-only tests (lines 110–130, 152–161, 265–275) into `src/components/SettingsView.test.tsx` (avoiding duplicates of existing `SettingsView.test.tsx` coverage).
     - Move `matchSupportedLocale` test (lines 500–506) into `src/i18n.test.ts` and add a `ru-RU` case.
     - Trim lines 434–459 (`it.each(['provider', 'account', 'sessions', 'instance', 'generation'])`) to 2 cases (`sourceKey` change vs `sourceGeneration`-only change).

---

## Workstream 4 — Rust Redundancy & Structural Cleanup

1. **Exact & subset duplicates to delete:**
   - `src-tauri/src/config.rs:1528` (`future_schema_is_never_downgraded`) — 100% duplicated by `config.rs:1541` (`invalid_existing_settings_are_never_replaced_by_defaults`).
   - `src-tauri/src/config.rs:1186` (`independent_reset_settings_round_trip`) & `1474` (`independent_settings_project_without_leaking_other_sources`) — trivial derived-serde duplicates already covered by `config.rs:1455,1486,1679` and `monitor/tests.rs:541`.
   - `src-tauri/src/pause_control/status.rs:550-558` (`a_failure_backoff_never_extends_the_health_freshness_window`) — 100% duplicated by `polling.rs:260-276`.
   - `src-tauri/src/pause_control/transport.rs:873-877` (`an_unparseable_payload_is_not_an_idle_observation`) — covered by `malformed_listings_fail_the_handshake_while_real_empty_lists_are_idle` (L921–952).
   - `src-tauri/src/codex/burn_rate/weighted.rs:429-438` (`the_metadata_survives_a_json_round_trip`) — covered by L476 and `shadow_tests.rs`.
   - `src-tauri/src/commands/settings.rs:807` (`the_update_channel_is_a_boolean_setting_that_defaults_to_stable`) — subsumed by `commands/settings.rs:619`.
   - `src-tauri/src/dock.rs:2051` (`docked_expanded_final_rect_covers_round_three_counterexample`) — ensure `(2124, 505)` is covered in `dock.rs:2013` and delete L2051.

2. **Consolidations / merges:**
   - `src-tauri/src/live_poll.rs`: move the combined `LiveState` throttling/recovery/retry-after unit test from `claude/live.rs:388-407` and `antigravity/live.rs:298-329` into `live_poll.rs`, deleting the two provider copies.
   - `src-tauri/src/tray.rs:1782-1795` (`blur_decision_inside_grace_period_defers_and_outside_hides`): fold `should_hide_on_tray_menu_blur` checks into `grace_period_hides_only_after_an_observed_blur_and_a_lost_focus` and delete the standalone duplicate.
   - `src-tauri/src/lib.rs:651-1090`: consolidate the 12 overlapping settings-window geometry persistence/cache tests into 3–4 focused tests (preserving every distinct edge case: zero size, minimized with/without cache, bad scale factor, fresh profile, live-beats-cache, poison resistance). Also delete trivial `tray_menu_focus_event_hides_only_when_blur_evaluator_approves` (`lib.rs:1093`).
   - `src-tauri/src/commands/settings.rs:659,672,735,773,817`: merge the repeated boolean default/patch/rejection boilerplate (`showPercentageGrid`, `recordUsageHistory`, `historyShowUsed`, `liveClaudeReading`, `showProviderLogo`) into one table-driven contract test (keeping the persistence-chain disk round-trip check from L773 without the bogus `fetch_add` lines).
   - `src-tauri/src/monitor/tests.rs:495-514`: drop the redundant `from_json_migrated` loop at the top of `migration_preserves_only_the_previously_enabled_protection_and_source_store_paths` (already tested in `config.rs:1248,1667`), keeping the `Registry` store-path and `Weak` cycle-leak assertions (L515–537).
   - `src-tauri/src/notify.rs:941` (`persisted_state_keeps_quota_slots_separate`): tighten to exercise `save_reset_state` + `load_reset_state` and camelCase wire keys on disk (or delete if redundant), and move `commands/settings.rs:586` (`update_notifications_are_localized_and_say_when_a_download_installs`) into `notify.rs`.
   - `src-tauri/src/config.rs:1053-1085` (`runtime_root_child_fixture` + `main_and_bridges_share_the_isolated_runtime_root`): rename `main_and_bridges_share_the_isolated_runtime_root` to reflect what it actually tests post-Option A (e.g., `runtime_dir_test_override_survives_child_process_unicode_paths`) — keeping the paired child fixture intact.

---

## Verification Checklist (Required Before Finishing)

Run all of the following locally on `chore/test-suite-cleanup` and confirm **zero failures and clean stderr**:

1. **Frontend tests & build:**
   ```powershell
   npm test
   npm run build
   ```
2. **DSH companion bridge tests:**
   ```powershell
   npm --prefix integrations/dsh-bridge test
   ```
3. **Full Rust workspace tests:**
   ```powershell
   cargo test --manifest-path src-tauri/Cargo.toml --workspace --locked
   ```
4. **PowerShell CI policy & packaging scripts:**
   ```powershell
   pwsh -File scripts/Test-MsiUpgradeIdentity.ps1
   pwsh -File scripts/Test-TauriRelease.ps1
   pwsh -File scripts/Test-ReleaseDraftPolicy.ps1
   ```
5. **Confirm `git status` is clean, no dead doc links remain, and no `#[ignore]` child-process fixtures were accidentally removed.**
6. **Commit workstreams cleanly** (e.g. 1 commit per workstream or 1–2 well-structured commits) and push `chore/test-suite-cleanup` to `origin` so the reviewer can inspect and verify Windows CI before merging into `main`.
