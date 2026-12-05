# Option A Stabilization & Cleanup Plan (`fix/option-a-stabilization`)

**Status:** Reviewed and verified on `fix/option-a-stabilization` (2026-12-05); ready to rebase/merge onto `origin/main` (`v1.12.2`).
**Branch:** `fix/option-a-stabilization` (branched from `main` at `ca83f11` / `v1.12.0`)  
**Decision baseline:** [docs/data-root-decision.md](data-root-decision.md) (Option A — permanently retain `%LOCALAPPDATA%\CodexUsageOverlay`, Tauri `identifier = "com.codex.usage.overlay"`, and legacy MSI `UpgradeCode`).

---

## 0. What Has Already Been Completed on This Branch

Before handoff, Section 3 (net-negative unintegrated prototypes & one-off probes) was already removed and committed on this branch:
- Deleted `src-tauri/crates/migration-policy/` (~10.3k LOC, 0% wired into production) and removed it from `src-tauri/Cargo.toml` and `src-tauri/Cargo.lock`.
- Deleted `src-tauri/crates/portable-update-archive/src/bin/published-archive-probe.rs`.
- Deleted one-off probe workflows & scripts: `.github/workflows/migration-msi-identity-probe.yml`, `.github/workflows/migration-writer-probe.yml`, `scripts/Find-LegacyMsiOwner.ps1`, `scripts/Test-PublishedWriterProbe.ps1`, `scripts/Test-PublishedLegacyUpdater.ps1`, `scripts/Test-PublishedDshWriter.mjs`, `scripts/published-dsh-probe-logic.mjs`, `scripts/test-published-dsh-probe.test.mjs`, `scripts/Test-MigrationReadonlyParent.ps1`, and removed the dead probe step from `.github/workflows/ci.yml`.
- Deleted `docs/full-product-migration-plan.md` and `docs/migration-baseline-inventory.md`, added [docs/data-root-decision.md](data-root-decision.md), updated cross-references in `docs/README.md`, `docs/implementation-plan.md`, `docs/migration-acceptance.md`, `docs/product-renaming-plan.md`, and `RELEASING.md` (also fixed missing `antigravity-usage-bridge` in `RELEASING.md`), and pointed `README.md` / `README.en.md` badges and download links to `SeptYagu/quota-maestro`.

**Do NOT re-introduce any of the removed crates, probe workflows, or `%LOCALAPPDATA%\QuotaMaestro` migration designs.**

---

## Strict Engineering Guardrails (Read Before Editing)

1. **Proportionality first:** QuotaMaestro is a lightweight Windows desktop overlay. Fix real user-facing bugs cleanly and idiomatically—do **not** introduce new Win32 NT handle-leasing layers, custom binary journals, adversarial local-attacker state machines, or scary "exit everything and open a GitHub issue" modal lockouts for transient Windows conditions.
2. **Never fail-closed on benign/transient Windows states:** Transient AV/Defender locks on `fs::rename`, benign reparse points on `%LOCALAPPDATA%` (volume mounts, Sandbox, Cloud Files), or a disabled quota guard must never brick app startup or connected CLIs.
3. **Preserve existing good hardening:** Keep `release-verifier` signature checks, pinned MSI `UpgradeCode`, `legacy-msi-owner` MSI detection (fixed for FAT32/exFAT), `portable-update-archive` dual-name support, SHA-256 package binding, deferred startup writes after single-instance, non-replacing DSH discovery hardlinks, and corrupted/newer-schema `settings.json` protection.
4. **Scoped commits, no version bump yet:** Make one clean commit per workstream (5 commits total, or logically split sub-commits). **Do NOT bump versions or create Git tags** (`v1.12.1` version bump and tagging happen only after final review and merge to `main`, per [AGENTS.md](../AGENTS.md)).
5. **Verify every change locally:** Run all checks in Section 6 before finishing.

---

## Workstream 1: Remove `%LOCALAPPDATA%\QuotaMaestro` Data-Root Conflict Guards & Simplify Startup/DSH Safety

### Why This Must Change
- Under Option A ([data-root-decision.md](data-root-decision.md)), nothing in QuotaMaestro creates or migrates to `%LOCALAPPDATA%\QuotaMaestro`. Keeping runtime "data-root conflict" guards across 20+ files is pure dead weight that introduces severe regressions:
  1. **Critical — Fail-closed CLI lockout:** `src-tauri/src/bin/claude_bridge.rs:180-223` and `src-tauri/src/bin/antigravity_bridge.rs:60-106` unconditionally block every Claude prompt/tool call and terminate every Antigravity invocation whenever `checked_runtime_dir()` or `guard.check()` fails—**even when quota protection is disabled**—and direct the user to *"open the app for recovery"*, while opening the app hits `abort_root_startup` (`src-tauri/src/lib.rs:39-42,467-477`) and immediately calls `std::process::exit(1)`.
  2. **High — `%LOCALAPPDATA%` reparse-point false positive:** `agent-bridge/src/lib.rs:63-97` rejects any `FILE_ATTRIBUTE_REPARSE_POINT` (`0x400`) on `%LOCALAPPDATA%` or `CodexUsageOverlay`, breaking legitimate volume mount points, relocated `AppData\Local` junctions, Windows Sandbox/Container virtualization, and Cloud Files.
  3. **Medium — Silent runtime desync:** `LegacyWriteGuard` pops a one-shot detached `MessageBoxW` (`config.rs:722-735`) with zero persistent UI state; afterward, the overlay still shows protection active while guard/snapshot/history/DSH writes silently stop or fail with opaque HTTP 503 errors (`dsh/mod.rs:659-664`, `dsh/auto.rs:420-426`).
  4. **Medium — Intra-process temp clobbering & bridge temp leaks:** `agent-bridge/src/lib.rs:251-284` uses a fixed `json.tmp-<pid>` in `write_json_atomic` (concurrent tasks in one process can clobber each other), while `write_json_atomic_guarded` leaks `.json.tmp-<pid>-0` on transient rename failures, eventually colliding on Windows PID reuse.
  5. **Medium — Fragile `startup_instance.rs`:** `src-tauri/src/startup_instance.rs:8-32` hardcodes `tauri-plugin-single-instance`'s private `{id}-sic`/`{id}-siw` window names while `Cargo.toml:34` leaves the plugin unpinned (`"2"`). It can also be bypassed by an elevated + unelevated pair (`CreateMutexW` returns `ERROR_ACCESS_DENIED`, so the second process creates its own `-siw` window and `FindWindowW` finds itself), and causes modal error dialogs on launch races.
  6. **Medium — `disconnect_dsh` lacks rollback and `dsh/setup.rs::same_path` fails on valid Windows path variants:** `commands/providers.rs:245-263` suspends/freezes DSH runtime before `save_settings_checked` without rolling back on failure; `dsh/setup.rs:247-269` doesn't normalize 8.3 short paths, `\\?\` prefixes, or duplicate separators; `dsh/auto.rs:381` swallows `managed_bridge_upgrade_needed` errors via `.unwrap_or(false)`.

### What To Change
1. **Remove `LegacyRootError` / `check_legacy_root` / `checked_runtime_dir` / `LegacyWriteGuard` / `write_json_atomic_guarded`:**
   - `src-tauri/crates/agent-bridge/src/lib.rs`:
     - Remove `LegacyRootError`, `ordinary_directory_or_missing`, `check_legacy_root`, `checked_runtime_dir`, `LegacyWriteGuard`, `write_json_atomic_guarded`, `record_block_guarded`, and `guarded_write_tests`.
     - Delete `src-tauri/crates/agent-bridge/tests/root_conflict.rs` and `src-tauri/tests/root_conflict_helpers.rs`.
     - Improve `write_json_atomic`: generate a unique temp filename per write (e.g., `<file>.tmp-<pid>-<atomic_seq>` with `create_new(true)`), `sync_all()`, briefly retry `fs::rename` on transient Windows sharing violations, and **remove the temp file if writing or renaming fails**.
   - `src-tauri/crates/agent-bridge/src/claude/cache.rs`: simplify `record_observation` / remove `LegacyWriteGuard` parameter and conflict-only tests.
   - `src-tauri/src/bin/claude_bridge.rs` & `src-tauri/src/bin/antigravity_bridge.rs`:
     - Use `agent_bridge::runtime_dir()` directly and remove `ROOT_WARNING`, `warn_hook`, and `LegacyWriteGuard` checks. Hooks must return cleanly (fail open) unless `GuardConfig.enabled` is true and quota thresholds actually trigger `GuardDecision::Block`.
   - `src-tauri/src/config.rs`, `src-tauri/src/lib.rs`, `src-tauri/src/monitor.rs`, `src-tauri/src/notify.rs`, `src-tauri/src/history/store.rs`, `src-tauri/src/commands/providers.rs`, `src-tauri/src/commands/updater.rs`, `src-tauri/src/commands/usage.rs`, `src-tauri/src/dsh/auto.rs`, `src-tauri/src/weekly_window.rs`, `src-tauri/src/codex/burn_rate.rs`, `src-tauri/src/codex/reader.rs`, `src-tauri/src/codex/reader/tests.rs`, `src-tauri/src/bin/portable_updater.rs`:
     - Remove `root_guard`, `check_root_for_write`, `abort_root_startup`, `data-root-warning`, and all `DATA_ROOT_CONFLICT` / `check_root` plumbing.
     - Keep using `write_json_atomic` cleanly across all JSON state writers (and remove fixed `.json.tmp` overwrites in `config.rs` / `notify.rs` / `burn_rate.rs` / `reader.rs` by routing through the improved unique-temp atomic helper or equivalent).
2. **Clean up `integrations/dsh-bridge/`:**
   - `integrations/dsh-bridge/index.js` & `integrations/dsh-bridge/test/bridge.test.js`:
     - Remove `checkRoot()`, `rootConflict` latching, and HTTP 503 `"App data location requires recovery"` responses for `%LOCALAPPDATA%\QuotaMaestro`.
     - **Keep** the security & publication hardening in `integrations/dsh-bridge/file-security.js` (protected DACL, non-replacing hardlink publication, owned-record cleanup, and rejecting symlinks/junctions in the discovery directory itself).
     - On non-Windows platforms, keep `defaultDiscoveryDirectory()` documented/consistent (or note Windows-only parity).
3. **Fix `dsh/setup.rs` & `disconnect_dsh`:**
   - `src-tauri/src/dsh/setup.rs`: keep safe directory creation and PowerShell ACL hardening; remove `ROOT_MISMATCH` if redundant with `runtime_dir()` or fix `same_path` using canonicalized/normalized Windows paths (handling `\\?\`, 8.3 names, and separators) so valid paths never false-fail; do not silently swallow setup check errors in `dsh/auto.rs:381`.
   - `src-tauri/src/commands/providers.rs`: in `disconnect_dsh`, save settings first (or restore `dsh_auto` / `monitor_enabled` if saving fails) so a failed save never leaves the runtime permanently frozen while settings still show DSH enabled.
4. **Simplify single-instance startup (`src-tauri/src/startup_instance.rs`, `src-tauri/src/lib.rs`, `scripts/Test-StartupSingleInstance.ps1`):**
   - **Keep** deferring `prepare_user_state` / all startup writes until after the single-instance plugin runs (`cb904ec`).
   - Remove the fragile hardcoded `{id}-sic`/`{id}-siw` `FindWindowW` inspection in `startup_instance.rs` (and `abort_instance_startup` modal error). Let `tauri-plugin-single-instance` handle single-instance forwarding cleanly (or if an extra mutex check is desired, own the mutex explicitly rather than inspecting another crate's private window names).
   - Update `scripts/Test-StartupSingleInstance.ps1` (still run in `.github/workflows/ci.yml:120`) to remove the deleted `QuotaMaestro` conflict and orphan-mutex modal-dialog probes while **keeping** the core regression test (lines 98–115): launching a second instance exits with code 0 without touching its data directory while the primary stays running.

### Required Tests
- `cargo test --manifest-path src-tauri/Cargo.toml --workspace --locked`
- `node --test integrations/dsh-bridge/test/*.test.js`
- Add unit tests for `write_json_atomic` confirming concurrent writers use distinct temp files and failed renames clean up temp files.
- Verify Claude and Antigravity bridge hooks fail open when `GuardConfig.enabled` is false (even if `%LOCALAPPDATA%\QuotaMaestro` exists).

---

## Workstream 2: Fix Settings & Usage History Persistence (Eliminate Permanent Lockouts)

### Why This Must Change
1. **Critical — Transient Windows `fs::rename` permanently bricks startup and saves (`src-tauri/src/config.rs:848-913`, `src-tauri/src/lib.rs:44-52,479-497`):**
   - `save_settings_checked` creates `.settings-<uuid>.tmp` and calls `fs::rename(&tmp, &path)` without retrying or cleaning up `&tmp` on error.
   - `load_settings_checked` refuses to start or save if *any* `.settings-<uuid>.tmp` exists.
   - `prepare_user_state` (`lib.rs:50-52`) unconditionally calls `save_settings_checked(&initial_settings)` on **every** launch—even when `settings.json` was already migrated and unchanged—and calls `std::process::exit(1)` on error.
   - On Windows, one transient Defender/AV scan lock during `fs::rename` permanently locks the user out of the app until they manually delete the hidden `.settings-*.tmp` file.
2. **High — History `rewrite_boundary` permanently locks up pruning & `clear()` after any crash-truncated record (`src-tauri/src/history/store.rs:166-181,279-312,354-358,393-396`):**
   - `append()` and `load()` explicitly survive crash-truncated lines (prepending `\n` on append, skipping unparseable lines on read).
   - `rewrite_boundary()` creates `*.jsonl.rewrite` with `create_new(true)` **before** parsing the source file (`store.rs:285-289`). When a boundary month has a crash-truncated line, parsing fails and leaves `*.jsonl.rewrite` behind.
   - `check_pending_rewrites()` then permanently blocks every `prune()`, `set_retention()`, and `clear()` across **all** providers/months with `PENDING_REWRITE`. `storage_info()` (`store.rs:356`) also fails with `InvalidData` on any truncated line.
3. **Low — History `Store` repeated prune retries & stale `cleanup_error` (`src-tauri/src/history/store.rs:241-259,324-368,427-456`):**
   - When `prune()` fails, `last_prune` is not updated, so every read (`records()`, `get_usage_history_series`) re-scans and retries `prune()`.
   - `storage_info()` sets `cleanup_error` on failure but never clears it once resolved, and skips lone `.jsonl.backup` files even though `load()` displays them.

### What To Change
1. **`src-tauri/src/config.rs` & `src-tauri/src/lib.rs`:**
   - **Keep** refusing to silently clobber an existing `settings.json` that is unreadable, invalid JSON, not a JSON object, or has `schemaVersion > CURRENT_SCHEMA_VERSION`.
   - In `load_settings_checked`:
     - Do **not** abort startup merely because a `.settings-*.tmp` or `settings.json.tmp` file exists when `settings.json` itself is present and valid! Best-effort remove stale `.settings-*.tmp` / `settings.json.tmp` orphans (ignoring deletion errors) once `settings.json` is verified valid, or ignore them. Only refuse startup if `settings.json` itself is corrupt/unreadable/newer-schema (or missing while a valid non-empty `.tmp` exists and you want to avoid silently discarding it—and even then, never brick on a 0-byte or failed write).
     - Return whether `settings.json` actually needs saving (e.g., fresh install or schema/migration changed serialized output) so `prepare_user_state` (`lib.rs:48-52`) **does not rewrite `settings.json` on every unchanged startup**.
   - In `save_settings_checked`:
     - Write to `.settings-<uuid>.tmp`, `sync_all()`, close file, then retry `fs::rename(&tmp, &path)` with short backoff (e.g., 5 attempts over ~250ms on transient `PermissionDenied` / Windows sharing errors).
     - If write, sync, or all rename retries fail, **best-effort remove `&tmp`** before returning `Err(...)` so a failed save never poisons future saves or restarts.
2. **`src-tauri/src/history/store.rs`:**
   - In `rewrite_boundary()`:
     - Read and filter lines from the source `.jsonl` file **first**, skipping malformed/crash-truncated lines consistently with `load()` (instead of aborting on the first bad line).
     - Only create `.jsonl.rewrite` once the retained output is ready; write + `sync_all()`, retry rename briefly, and **remove `.jsonl.rewrite`** if writing/renaming fails while the original `.jsonl` is still intact.
     - If a previous crash genuinely left a `.jsonl.backup` without a `.jsonl`, recover cleanly on load/prune (promote `.jsonl.backup` back to `.jsonl` or treat it consistently in `storage_info()`).
   - Never let a leftover `.rewrite` file block `clear()` — `clear()` is an explicit user-confirmed wipe and should remove `.jsonl`, `.jsonl.backup`, and `.jsonl.rewrite` files cleanly and clear `cleanup_error`.
   - Make `storage_info()` tolerate crash-truncated lines the same way `load()` does, account for lone `.jsonl.backup` files, and clear `cleanup_error` once healthy.
   - Update `last_prune` (or add a retry backoff) when `prune()` fails so read-only calls don't repeatedly re-scan disk.

### Required Tests
- `config.rs` tests:
  - Corrupt `settings.json` and `schemaVersion > CURRENT_SCHEMA_VERSION` are still rejected without overwriting.
  - Existing valid `settings.json` + leftover `.settings-<uuid>.tmp` loads cleanly without bricking startup.
  - Failed rename cleans up `.settings-<uuid>.tmp` and leaves existing `settings.json` intact.
  - Unchanged startup does not rewrite `settings.json`.
- `history/store.rs` tests:
  - Boundary `.jsonl` containing a crash-truncated trailing line prunes cleanly without leaving `.jsonl.rewrite` or triggering `PENDING_REWRITE`.
  - `storage_info()` succeeds on files with a truncated line and clears `cleanup_error` after recovery.
  - `clear()` succeeds even if a leftover `.jsonl.rewrite` or `.jsonl.backup` exists.

---

## Workstream 3: Fix Portable Updater & `legacy-msi-owner`

### Why This Must Change
1. **High — Portable updates break completely on FAT32/exFAT/SMB drives even with zero MSI installs (`src-tauri/crates/legacy-msi-owner/src/lib.rs:240-251,397-424`, `src-tauri/src/commands/updater.rs:99-101,271`):**
   - `windows_impl::find()` calls `FileEvidence::open(executable)?` (which requires NTFS/ReFS 128-bit `FileIdInfo`) **before** calling `MsiEnumRelatedProductsW`. On FAT32/exFAT USB drives or SMB shares, `FileIdInfo` fails with `ERROR_INVALID_PARAMETER` / `ERROR_NOT_SUPPORTED`, mapping to `PortableUpdateRisk::Unavailable` and blocking all portable updates even on machines with zero MSI installs.
2. **High — Parent-exit race & PID-reuse hang in `portable_updater::wait_for_process` (`src-tauri/src/bin/portable_updater.rs:181-197,249-252`, `src-tauri/src/commands/updater.rs:292-295`):**
   - The overlay spawns the freshly extracted helper passing its PID and immediately exits. If the parent finishes exiting before `OpenProcess(PROCESS_SYNCHRONIZE, false, pid)` runs (after Defender scans the new `.exe`), `OpenProcess` returns `ERROR_INVALID_PARAMETER` and aborts the update with a scary recovery `MessageBoxW`. Conversely, if Windows reuses `pid`, `WaitForSingleObject(..., INFINITE)` hangs forever.
3. **Medium — Unbounded disk growth from uncleaned `.exe.previous-*` backups & `.quota-maestro-update-*` staging dirs (`portable_updater.rs:54-74,307-332`):**
   - Currently, backups and staging directories are never cleaned up automatically and accumulate forever on disk.
4. **Medium — Interactive portable updates delay bridge replacement by 30s and silently drop failed bridge renames (`portable_updater.rs:54-74,307-332`):**
   - On `--restart-staged-bound`, the helper spawns the new overlay, sleeps 30s while holding `.quota-maestro-portable-update.lock`, then calls `install_bridges()` (`let _ = fs::rename(...)`) and immediately deletes staged bridges even if rename failed (e.g., if a hook or the newly started overlay opened a bridge).
5. **Medium — Blocking MSI probe & installer/ZIP I/O on Tokio worker / main loop (`commands/updater.rs:215-276,408-412`):**
   - `install_pending_update` runs `install_verified_bytes` synchronously on the Tokio async thread while holding `update_install` + `pending_update` mutexes; if a prepared package fails permanently (e.g., MSI-owned portable target), it restores `package` into `state.prepared_update`, causing `install_prepared_update_on_exit` to fail again on quit.
6. **Medium — Missing `MsiViewClose` in `legacy-msi-owner` (`legacy-msi-owner/src/lib.rs:207-215,357-394`):**
   - Early error returns drop executed MSI views via `MsiCloseHandle` without `MsiViewClose`, and `product: [u16; 39]` isn't checked for null termination (`product[38] == 0`).
7. **Low — 0-byte `.quota-maestro-portable-update.lock` crash lockout (`portable_updater.rs:137-169`) & swallowed auto-update errors (`commands/updater.rs:156-164`):**
   - A crash between `create_new` and `write_all` leaves a 0-byte lock file that permanently rejects future portable updates with `"unrecognized update lock"`.
   - `check_and_notify_auto_update` only `eprintln!`s errors instead of storing them in `state.update_error`, hiding MSI-blocked update errors in Settings.

### What To Change
1. **`src-tauri/crates/legacy-msi-owner/src/lib.rs`:**
   - Move `MsiEnumRelatedProductsW` enumeration **before** `FileEvidence::open(executable)`. If zero related MSI products exist (`NO_MORE_ITEMS` on index 0), immediately return `Ok(Ownership::Unknown)` without ever calling `FileIdInfo`. Only open `FileEvidence` lazily once a related MSI product is actually found (and verify `product[38] == 0`).
   - Add a `ViewHandle` RAII guard calling `MsiViewClose` before `MsiCloseHandle` on drop.
2. **`src-tauri/src/bin/portable_updater.rs` & `src-tauri/src/commands/updater.rs`:**
   - **Parent-exit race:**
     - When `OpenProcess(PROCESS_SYNCHRONIZE, false, pid)` fails with `ERROR_INVALID_PARAMETER`, treat the parent as already exited (do not abort the update!)—and for our own new invocations (`--restart-staged-bound` / `--no-restart-staged-bound`), optionally pass an inheritable waitable process handle (or verify parent exit with a bounded retry on target `.exe` move) while preserving backward compatibility with legacy 5-arg `--restart` / `--no-restart` callers. Never wait `INFINITE` on an unverified raw PID without guarding against PID reuse (e.g., verify creation time / handle inheritance, or bounded wait + target-file-unlock check).
   - **Bridge replacement timing & reliability:**
     - Replace `claude-usage-bridge.exe` and `antigravity-usage-bridge.exe` (saving backups if desired for rollback) **before** launching the new overlay (with a brief retry loop if a short-lived CLI hook holds the exe), and log/preserve the staged copy if replacement still fails rather than silently swallowing `Err` and deleting it.
   - **Automatic cleanup of backups & staging dirs:**
     - In `--restart*` mode, once the restarted app passes the health check (keep health window reasonable, e.g. 5–10s instead of 30s if no reason for 30s, or clean up cleanly after health check), remove the `.exe.previous-*` backup and staging artifacts (except the running helper exe itself, which cannot self-delete on Windows).
     - Add a lightweight best-effort startup cleanup in the main app (`src-tauri/src/lib.rs` or `commands/updater.rs`, only in portable mode after startup succeeds!) that removes stale `*.exe.previous-*`, `*.exe.previous`, and `.quota-maestro-update-*` folders from `current_exe().parent()` when no `.quota-maestro-portable-update.lock` is active. That way both `--restart*` and `--no-restart*` (update-on-exit) retain backups across the restart boundary for rollback, and clean them up automatically once the new version starts cleanly!
     - Update `scripts/Test-PortableUpdateRetention.ps1` if needed so `--no-restart*` behavior remains verified accurately (in `--no-restart*`, the helper still leaves the backup until the new app starts).
   - **Lock file resilience:** In `portable_updater.rs`, treat a 0-byte `.quota-maestro-portable-update.lock` (when we successfully acquire the exclusive OS lock on it) as recoverable rather than permanently rejecting it as `"unrecognized update lock"`.
   - **Async & error handling in `commands/updater.rs`:**
     - Offload blocking `install_verified_bytes` work (`reject_detected_msi_portable_target`, ZIP staging, `update.install`) onto `tokio::task::spawn_blocking` (without holding `pending_update` mutex across blocking I/O).
     - Do not re-store a prepared update into `state.prepared_update` when installation failed due to a permanent incompatibility (such as detected MSI ownership).
     - Store actionable errors from `check_and_notify_auto_update` (e.g., MSI-blocked portable update) into `state.update_error` so Settings displays them clearly (avoiding noisy transient network errors if existing behavior intentionally suppresses offline noise).

### Required Tests
- `legacy-msi-owner` unit test verifying `find()` does not fail with `FileEvidence` error when no related MSI products exist (or verifying lazy `FileEvidence` path).
- `portable_updater` unit tests for:
  - Already-exited parent PID does not abort update.
  - 0-byte lock file recovery.
  - Bridges replaced before restart + rollback restores backups cleanly.
  - Portable startup cleanup removes old `.exe.previous-*` and `.quota-maestro-update-*` folders while respecting an active update lock.
- `scripts/Test-PortableUpdateRetention.ps1` & `scripts/Test-MsiUpgradeIdentity.ps1`.

---

## Workstream 4: Fix Product Feature & UI Bugs (Antigravity, Codex, Claude Cache, Weekly Window, Frontend)

### Why These Must Change & Exact Fixes

1. **High — Case-sensitive & verbatim-prefix-blind `workspace_key` drops valid Windows workspace sessions**
   - **Files:** `src-tauri/src/workspace.rs:44-54`, `src-tauri/src/antigravity/workspace.rs`, `src-tauri/src/pause_control/workspace.rs`
   - **Why:** Rust's `Path::eq` compares Windows `Component::Normal` case-sensitively (`D:\Source\App` ≠ `D:\source\app`) and treats `\\?\D:\...` (`VerbatimDisk`) as unequal to `D:\...`. If the folder picker casing differs from Codex/ACP `cwd`, all matching sessions vanish (or duplicates across `pinnedThreads`/`threads` are dropped as contradictory).
   - **Fix:** Normalize `workspace_key` on Windows (strip `\\?\` verbatim disk prefix if present, fold drive letter and path components consistently—e.g. lowercase UTF-8/Unicode normalization matching `antigravity/discovery.rs:148-152`), and add unit tests with mixed casing and `\\?\` prefixes for both Codex and Antigravity workspace inspection.

2. **High — Changing `antigravityCliPath` does not clear `antigravity_live` failure/throttle cache or wake polling**
   - **Files:** `src-tauri/src/monitor.rs:148-177,213-215,244-268`, `src-tauri/src/config.rs:196-200`
   - **Why:** After a failed probe (`MissingExecutable`), fixing or clearing `antigravityCliPath` still serves the cached failure for up to 60s (`MIN_INTERVAL`), even on manual "Refresh Now", and doesn't wake the poller.
   - **Fix:** Track `old.antigravity_cli_path != next.antigravity_cli_path` in `monitor.rs` (`antigravity_live_changed`, `urgent`, `read_changed`), reset `antigravity_live` state on path change, and add a unit test confirming immediate refresh after path change.

3. **Medium — `antigravity/discovery.rs` `command_version` pipe deadlock, `.cmd` orphan leak, ignored exit status, and IDE update-lock race**
   - **Files:** `src-tauri/src/antigravity/discovery.rs:191-275,309-322`
   - **Why:**
     - `command_version` calls `try_wait()` in a loop before reading `stdout`, deadlocking for 5s if any binary/wrapper outputs >4 KiB.
     - `agy.cmd` spawns `cmd.exe` without `ProcessTreeGuard` (unlike `live.rs:86-129`), leaking child processes on timeout.
     - Non-zero exit status is ignored (`Ok(Some(_)) => break`), allowing error output containing numbers to parse as a version.
     - `discover()` runs `facts()` (spawning `agy.exe --version`) *before* checking `updating(candidate)` (`.agy-install.lock` / `.next`), locking `agy.exe` while the Antigravity IDE is replacing it.
   - **Fix:** Drain `stdout` concurrently (e.g., bounded reader thread with cap, e.g., 64 KiB) while waiting for exit; attach `ProcessTreeGuard` on Windows; require `status.success()`; and in `discover()`, check `updating(candidate)` first so an updating IDE copy is not spawned for `--version` (rely on cached facts or sidecar only while updating).

4. **Medium — Custom `antigravityCliPath` pointing to incompatible CLI stays chosen and renders contradictory UI**
   - **Files:** `src-tauri/src/antigravity/discovery.rs:279-302`, `src-tauri/src/antigravity/live.rs:59-74,150-154`, `src/components/AntigravityConnection.tsx:31-60,117-129,165`, `src/App.tsx:16-31`
   - **Why:** When `setting` is set and `facts.incompatible == true`, `discover()` still sets `chosen: true` and `order: vec![path]`, `live.rs` maps `rejects_probe_flags` to `FailureKind::MissingExecutable`, and UI displays *"agy CLI was not found"* right above *"Live reading uses agy 1.0.7"*. Also `AgyCliPanel` hides when live polling is off even though ACP workspace uses `antigravityCliPath`, `errorTargetsForPatch` in `App.tsx` doesn't map `antigravityCliPath` / `claudeCacheObservation` to their providers, and `live::local_cli_command` sets `.current_dir(temp_dir())` without `std::path::absolute(cli)`.
   - **Fix:**
     - Distinguish incompatible CLI from missing executable in `FailureKind` / UI (or render the incompatible notice on `chosen` and omit incompatible custom paths from `order` until the file changes).
     - Keep `AgyCliPanel` accessible in Antigravity settings when relevant, map `antigravityCliPath` / `antigravityLivePolling` / `claudeLivePolling` / `claudeCacheObservation` in `src/App.tsx::errorTargetsForPatch`, and call `std::path::absolute(cli)` in `live::local_cli_command`.

5. **Medium — `ReservationGuard::drop` overwrites positively confirmed pause with `"unknown" / "submissionUnknown"`**
   - **Files:** `src-tauri/src/pause_control/mod.rs:924-956,1004-1026`
   - **Why:** When `send_thread_message` returns `Ok(true)`, `confirmed_count` increments unconditionally, yet `guard.mark_confirmed()` is skipped if `controller.generation` changed without carrying forward—causing `Drop` to overwrite target telemetry to `phase = "unknown"`, `reason = Some("submissionUnknown")`.
   - **Fix:** Always call `guard.mark_confirmed()` when `confirmed == true` (while keeping `controller.confirm(&keys)` gated on current generation / carry-forward as appropriate), and add a unit test covering a generation change arriving while `send_thread_message` is in flight.

6. **Medium — Codex bridge candidate ordering (`pipe × 32 caller_thread_ids`) lets one hung pipe exhaust the 5s deadline**
   - **Files:** `src-tauri/src/pause_control/transport.rs:204-219`, `src-tauri/src/pause_control/workspace.rs:34-67`, `src-tauri/src/pause_control/mod.rs:707-720,806-826`
   - **Why:** Outer loop is pipes, inner loop is up to 32 `caller_thread_ids`. One stale/hung pipe consumes the entire 5s `DELIVERY_DEADLINE` before the live pipe is ever tried.
   - **Fix:** Round-robin across pipes first (outer loop caller_thread_id index / inner loop pipes, or skip a pipe for the rest of the batch once it times out / fails to connect), and add a unit test verifying a live second pipe succeeds even when the first pipe hangs/fails.

7. **Medium — Claude prompt cache observation: 0s skew tolerance, ignored `CLAUDE_CONFIG_DIR`, sync 16 MB I/O on Tokio thread**
   - **Files:** `src-tauri/crates/agent-bridge/src/claude/cache.rs:74-85`, `src-tauri/crates/agent-bridge/src/claude.rs:66-74`, `src-tauri/src/commands/providers.rs:439-463`
   - **Why:** Zero slack on `expires <= now + ttl.seconds()` turns +1s rounding/clock skew into `CacheState::Unknown`; `account_identity` reads `~/.claude.json` directly, ignoring `CLAUDE_CONFIG_DIR` (unlike `claude/install.rs:35-41`); `claude_connection_status` performs synchronous 16 MB JSON reads + directory scans directly on the Tokio worker thread.
   - **Fix:** Allow small clock-skew/rounding slack (e.g., 5 seconds) in `cache.rs`; honor `CLAUDE_CONFIG_DIR` in `claude.rs::account_identity()`; run the disk I/O in `claude_connection_status` inside `tokio::task::spawn_blocking`.

8. **Medium — Weekly window rollover has 0s jitter tolerance and can freeze its baseline for an entire week**
   - **Files:** `src-tauri/src/weekly_window.rs:25-29,159-193`
   - **Why:** If `resets_at` jitters even 1 second earlier on a new week (common with Antigravity's `now + reset_in_seconds.round()`), `window.starts_at < previous.ends_at` fails both branches and freezes `next.window` on the expired week for 7 days; backward wall-clock steps (`at <= saved.observed_at`) also freeze updates until wall time catches up.
   - **Fix:** Add reasonable jitter/skew tolerance (e.g., 120 seconds) around `previous.ends_at` and `Window::observed`, and handle small backward clock steps without wedging state. Add unit tests for ±1s and ±30s `resets_at` jitter across a weekly rollover.

9. **Medium & Low — Frontend & i18n polish**
   - `src/components/BridgeConnectionCard.tsx:77-107`: Add request sequence ID + unmount guard so stale async polls cannot overwrite Connect/Disconnect responses; clear `actionError` on successful `refresh()`; re-run `refresh()` when relevant provider settings (`antigravityCliPath`, `antigravityPool`, `antigravityLivePolling`, `claudeCacheObservation`) change.
   - `src/components/ProtectionStatus.tsx:18-60,90-105`: Replace single `resumingThreadId: string | null` with a `Set<string>` so concurrent Resume clicks don't clobber each other; reset `resumeError` when `targetProvider` changes; truncate long 36-char UUIDs consistently with the rest of the UI.
   - `src/components/WorkspaceSessions.tsx:42-52`: Remove duplicate `aria-label` on inner `<ul>` and add dark-mode border color (`border-slate-300 dark:border-slate-600`).
   - `src/components/ClaudeConnection.tsx:54` & `src/components/BridgeConnectionCard.tsx:112`: Pass `i18n.resolvedLanguage` to `.toLocaleString()`.
   - `src/locales/ru-RU.json:271`: Update `cancelResumePlans` to match the current `"Clear paused chats"` meaning used in `en-US`, `zh-CN`, and `zh-Hant`.

---

## Workstream 5: Release Scripts, README Cleanup & `v1.12.0` Release Hygiene

### Why This Must Change
1. **High — `Assert-RemoteReleaseTag` vulnerable to GitHub `/git/ref/` prefix fallback (`scripts/ReleaseDraftPolicy.ps1:69-78`):**
   - If `$Tag` was deleted while a single prefix-matching tag (e.g. `v1.12.0-preview.1`) exists on the same commit, GitHub's `/git/ref/tags/<tag>` returns HTTP 200 with a 1-element JSON array, and PowerShell silently unwraps `.object`.
2. **Low — Minor PowerShell release script inconsistencies (`scripts/Merge-TauriRelease.ps1:20-40`, `scripts/ReleaseDraftPolicy.ps1:2-7,65,89`):**
   - `Merge-TauriRelease.ps1` uses case-insensitive `[ordered]@{}` instead of ordinal comparison for asset keys; `ReleaseDraftPolicy.ps1` accepts `+` in its tag regex (unlike `Build-TauriRelease.ps1`) and omits `targetCommitish` validation.
3. **Medium — Obsolete recovery disclaimers & missing `v1.12.0` changelog/release notes:**
   - Once Workstreams 1–3 remove data-root conflict locks, auto-clean portable backups, and fix transient settings/history lockouts, the 4 wall-of-text recovery paragraphs in `README.md:34-40` and `README.en.md:34-40` (plus the data-root conflict paragraphs in `docs/dsh-subscription.md:46,57` and `integrations/dsh-bridge/README.md:67`) become false and unnecessarily alarming.
   - `v1.12.0` (`ca83f11`) was tagged without `docs/releases/v1.12.0.md` or a `## [1.12.0]` section in `CHANGELOG.md` (and `## [1.11.3]` has no date).

### What To Change
1. **`scripts/ReleaseDraftPolicy.ps1` & `scripts/Test-ReleaseDraftPolicy.ps1`:**
   - In `Assert-RemoteReleaseTag`, parse `$parsed = $json | ConvertFrom-Json`, assert `$parsed -isnot [Array]` and `$parsed.ref -ceq "refs/tags/$Tag"` before inspecting `$parsed.object`. Add a regression test in `Test-ReleaseDraftPolicy.ps1` mocking a 1-element array prefix-match response and confirming it fails.
   - Align tag regex with `Build-TauriRelease.ps1` (`^v\d+\.\d+\.\d+(?:-[A-Za-z0-9.-]+)?$`) and verify `targetCommitish` when present on the draft.
2. **`scripts/Merge-TauriRelease.ps1`:** Use case-sensitive ordinal dictionaries (`[Collections.Specialized.OrderedDictionary]::new([StringComparer]::Ordinal)` or explicit ordinal duplicate checks) for asset names.
3. **Update user-facing docs to match the cleaned-up Workstreams 1–3 behavior:**
   - `README.md` and `README.en.md`: replace lines 34–40 with concise, accurate notes (portable updates automatically clean up previous backups after a successful restart; corrupted/newer-schema `settings.json` refuses to overwrite with defaults; `%LOCALAPPDATA%\CodexUsageOverlay` is retained permanently for compatibility).
   - `docs/dsh-subscription.md` & `integrations/dsh-bridge/README.md`: remove references to `%LOCALAPPDATA%\QuotaMaestro` pausing/conflicts.
4. **Backfill `v1.12.0` release hygiene:**
   - Add `docs/releases/v1.12.0.md` documenting what shipped in `v1.12.0` (Antigravity CLI discovery & custom CLI path, Claude prompt cache observation, weekly quota rollover evidence, Codex & Antigravity workspace session inspection, Codex manual resume hardening, MSI `UpgradeCode` pinning & MSI-vs-portable update protection, release draft & signature verification).
   - Update `CHANGELOG.md`: add date to `## [1.11.3] - 2026-11-30`, add `## [1.12.0] - 2026-12-01`, and list this branch's stabilization fixes under `## [Unreleased]` ready for `v1.12.1`.

---

## 6. Verification Checklist (Run Before Handing Back for Review)

All commands below must exit `0` with zero failures:

```powershell
# Frontend typecheck, build & tests
npx tsc --noEmit
npm run build
npm test

# DSH companion tests
npm --prefix integrations/dsh-bridge test

# Rust workspace tests (locked!) & clippy check
cargo test --manifest-path src-tauri/Cargo.toml --workspace --locked
cargo clippy --manifest-path src-tauri/Cargo.toml --workspace --all-targets

# Packaging & release policy PowerShell regression tests
pwsh -NoProfile -File scripts/Test-MsiUpgradeIdentity.ps1
pwsh -NoProfile -File scripts/Test-TauriRelease.ps1
pwsh -NoProfile -File scripts/Test-ReleaseDraftPolicy.ps1

# Git whitespace / diff sanity check
git diff --check
```

Do **not** push to `main` or create any release tags—leave all changes cleanly committed on `fix/option-a-stabilization` for review, cleanup, and merge.
