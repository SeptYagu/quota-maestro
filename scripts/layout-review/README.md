# Offline window review

Run from the repository root with the locked app dependencies, Node 22 and an external Playwright installation. The default browser is Edge. The cloud run used Playwright 1.62.1, Chromium 156.0.8078.79 and axe-core 4.14.1. The tools stay outside the application dependency graph.

```sh
node scripts/layout-review/review.cjs
node scripts/layout-review/review.cjs --chromium /usr/bin/chromium --axe /path/to/axe-core/axe.min.js
```

- Use `--playwright /path/to/node_modules/playwright` if Node cannot resolve the module.
- Use `--output <directory>` to change the destination from `output/layout-review`. Use a fresh directory for each comparison. PNGs and `review.json` are overwritten on subsequent runs.
- Omit `--only` for a complete review. The subsets are `--only snapshots`, `--only interactions`, `--only states`, `--only minimax` and `--only layouts`. Without `--axe`, the layout checks still run but the accessibility scan count is zero.
- For a before/after comparison, run the same absolute path to `review.cjs` from a separate checkout of the original commit with `--only snapshots`. Use the same browser, fonts and viewport settings. The screenshot stylesheet hides the project's public contact address in the footer.

Vite binds to loopback on port 1428 or the next free port. The test-only HTML transform initializes Tauri's mock IPC and mock windows before importing the real React entry. Browser requests outside that origin are blocked. Time is fixed at 2026-12-28 18:00 in Asia/Shanghai. All provider, settings, sign-in status and history inputs are synthetic. The script never starts the native executable.

The layout pass expands disclosures, checks the host and scrolling panel for horizontal overflow, and checks the center of each enabled control after scrolling it into view. The interaction pass separately exercises mouse, keyboard and emulated touch input. Media queries and device scale factors cannot reproduce Windows monitor transitions, taskbar behavior or a screen reader. See [DESIGN.md](../../DESIGN.md) and the [existing display QA](../display-controls-qa/README.md) for the native follow-up.

The states pass covers read and write recovery, unavailable DSH with fresh local Codex data, and the difference between accepted requests and verified interruptions. Its 13 synthetic Auto frames are reduced outputs from [the Rust presentation cache](../../src-tauri/src/presentation.rs). They include both directions of the two-observation grace period, a same-second correction and zero on recovery. Two additional failed refresh events retain the preceding published usage. The replay checks how the browser displays native projections. Run the native [availability tests](../../src-tauri/src/presentation/availability.rs), [monitor tests](../../src-tauri/src/monitor/tests.rs) and DSH tests in Windows CI to validate the producers.
