# Data Root & Compatibility Identity Decision (Option A)

**Status:** Adopted (2026-12-05). Supersedes the removed `docs/full-product-migration-plan.md` and `docs/migration-baseline-inventory.md` (preserved in Git history up to `ca83f11` / `v1.12.0`).

## Decision

QuotaMaestro **permanently retains** `%LOCALAPPDATA%\CodexUsageOverlay` as its local application data directory (alongside Tauri identifier `com.codex.usage.overlay`, the legacy MSI `UpgradeCode` `{11409595-8169-536D-B99D-59B7831A5755}`, and existing bridge/hook identifiers).

We will **not** automatically move or split user data into `%LOCALAPPDATA%\QuotaMaestro`.

## Rationale

1. **Empirical probe findings (`2026-12-01`):**
   - Already-published `v1.11.x` binaries, Claude/Antigravity CLI hooks, and the external `dsh-codex-usage-overlay-bridge` Node plugin hardcode `%LOCALAPPDATA%\CodexUsageOverlay`.
   - Isolated Windows runner experiments confirmed that holding an exclusive directory handle on the legacy root does **not** prevent writes through already-open child handles, direct child file creation, or published DSH/bridge writers.
   - Attempting to engineer an automatic zero-race data-directory migration produced ~10,300 LOC of unintegrated Win32 prototype code (`migration-policy`) plus aggressive fail-closed runtime guards that broke legitimate Windows setups (transient AV rename locks, `%LOCALAPPDATA%` reparse points, fail-closed CLI hooks when protection was disabled).
2. **Proportionality & user safety:**
   - End users rarely interact with `%LOCALAPPDATA%`; retaining a stable internal folder name across a rebrand is standard Windows desktop practice and guarantees seamless upgrades, rollbacks, multi-user MSI installations, and bridge compatibility with zero split-brain risk.
   - User-visible branding (UI, tray, notifications, documentation, and optional future installer/display-name polish) remains decoupled from the internal `%LOCALAPPDATA%\CodexUsageOverlay` path.

## Operational Consequences

- **No `%LOCALAPPDATA%\QuotaMaestro` conflict checks:** Neither the main app, portable updater, CLI bridges, nor `dsh-bridge` creates or guards against `%LOCALAPPDATA%\QuotaMaestro`.
- **Single source of truth for local files:** All components read and write `%LOCALAPPDATA%\CodexUsageOverlay` (settings, usage history, snapshots, guard config/state, DSH discovery records).
- **Resilient normal-case persistence instead of permanent lockouts:**
  - `settings.json` refuses to silently overwrite genuinely corrupted files or newer `schemaVersion` files with defaults, but cleans up transient temp files instead of bricking startup on Windows AV sharing errors.
  - Usage history rewrites validate lines before writing temp files and recover cleanly without permanently blocking pruning or `Clear history`.
  - Portable updates keep staging isolation, digest verification, and MSI ownership detection (preventing portable updates from overwriting custom-directory MSI installs), while automatically cleaning up old backups once a new version starts cleanly.
- **Historical context:** Bridge release `v1.11.2` (`SeptYagu/codex-usage-overlay`) and `v1.11.3` / `v1.12.0` (`SeptYagu/quota-maestro`) are already published; see [migration-acceptance.md](migration-acceptance.md) for the historical two-hop verification record.
