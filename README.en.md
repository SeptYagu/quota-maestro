# QuotaMaestro (formerly Codex Usage Overlay)

[![GitHub Release](https://img.shields.io/github/v/release/SeptYagu/quota-maestro?color=3b82f6&logo=github)](https://github.com/SeptYagu/quota-maestro/releases/latest)
[![CI](https://github.com/SeptYagu/quota-maestro/actions/workflows/ci.yml/badge.svg)](https://github.com/SeptYagu/quota-maestro/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/License-MIT-10b981.svg)](LICENSE)
[![Platform](https://img.shields.io/badge/Platform-Windows-0078D6?logo=windows)](https://github.com/SeptYagu/quota-maestro/releases/latest)

[简体中文](README.md) · English

A small always-on-top Windows overlay that shows how much of your AI coding quota is left. It shows the remaining 5-hour and weekly quota for **Codex**, **Claude Code**, **Antigravity**, **MiniMax Code** and **DSH Codex subscriptions**, with reset countdowns, burn rate and usage history. It can also pause or block requests before a quota runs out.

## Features

- **Remaining quota at a glance.** The 5-hour and weekly percentages are color-coded, with reset countdowns, an optional burn rate (%/h) and, where the provider reports one, the credit balance.
- **Several providers at once.** Every enabled provider is monitored in the background. Click the provider logo to switch, or let the overlay rotate through them.
- **Protection when quota runs low.** Codex, MiniMax Code and DSH can automatically request a pause in eligible active sessions. Claude Code and Antigravity can block new requests through hooks. Each provider has its own thresholds.
- **Reset notifications** for each quota, with the Windows sound or your own audio file.
- **Usage history.** A timeline, daily consumption and past quota windows, kept on your computer.
- **Edge docking and click-through.** Collapse the overlay into two slim bars at a screen edge or let clicks reach the window underneath.
- English, Simplified Chinese, Traditional Chinese and Russian.

## Install

Get the NSIS installer (`-setup.exe`), MSI installer, or portable ZIP from the [QuotaMaestro releases page](https://github.com/SeptYagu/quota-maestro/releases/latest):

- `x64` is for most Intel and AMD PCs; `arm64` is for ARM PCs such as Snapdragon laptops.
- New NSIS installs default to `%LOCALAPPDATA%\Programs\QuotaMaestro`; MSI installs default to `%ProgramFiles%\QuotaMaestro`. In-place upgrades use the registered location.
- For the portable ZIP, extract it and run `QuotaMaestro.exe`. Existing links to `CodexUsageOverlay.exe` can use the compatibility entry.
- `SHA256SUMS.txt` lists checksums for every package.

You need Windows 10 or 11 with WebView2, plus at least one supported provider installed and signed in.

**Updates.** The tray menu shows when a new version is available; click the status line to install it. In Settings → General you can let the app check automatically and install updates when you exit. Turn on **Include preview releases** to also get preview builds. Each copy only updates to packages of its own architecture. To move an x64 install to the native ARM64 build, install the ARM64 package once; your settings and history are kept.

**Portable updates** retain the previous program for recovery and automatically clean up old backups and staging files after a healthy startup. If an MSI installation is detected, portable updates refuse to overwrite it.

**Settings and history** recover from interrupted writes. QuotaMaestro preserves an unreadable, damaged, or newer-schema `settings.json` to protect existing settings. Usage history skips incomplete records left by an interrupted write.

**Compatibility.** QuotaMaestro permanently uses `%LOCALAPPDATA%\CodexUsageOverlay` for settings, usage history, and bridge data, and keeps existing hook/bridge identifiers so upgrades carry forward seamlessly.

## Using the overlay

- **Move** it by dragging with the left mouse button. **Right-click** for the menu: refresh, settings, usage history, hide, quit.
- **Tray icon:** left-click shows or hides the overlay, and right-click opens the tray menu. The icon is a small quota ring for the provider on screen, and its tooltip shows the numbers.
- **Switch providers** by clicking the logo at the start of the overlay. **Automatically rotate quotas** (Settings → Quota rotation) cycles through the providers you choose every 3–30 seconds, and pauses while you hover or interact.
- **Auto hide at screen edge** immediately collapses an overlay already at an outer edge, even with click-through on. You can also drag it to an outer edge. The seam between monitors stays clear. Turn off click-through to expand the bars on hover.
- **Edge bars** keep rotating while collapsed. With rotation and **Show provider logo** enabled, the current provider appears below vertical bars or to the left of horizontal bars. The optional 10% grid works in both layouts. Hiding the overlay completely pauses rotation.
- **Mouse click-through** lets clicks reach the windows behind the overlay. Turn it off again from the tray menu.
- Under **Settings → Overlay**, choose the *Grouped capsule* or *Metric stacks* layout, a size from 100% to 250%, background transparency, and whether to show credits and burn rates.

### Change the theme

Go to **Settings → Overlay → Appearance → Theme**. **Follow Windows** uses the default Windows app mode. Choose **Light** or **Dark** to keep a fixed theme.

Changes apply immediately to the overlay, Settings, Usage history and the tray menu, including the Settings and Usage history title bars. Your choice is kept when the app restarts.

The theme selector was added after `v1.11.1`. See the [changelog](CHANGELOG.md) for release status.

## Settings

Open Settings from the tray or the overlay's right-click menu. A sidebar holds the app-wide pages:

- **General:** language, start on boot and updates.
- **Overlay:** appearance, what the overlay shows, and behavior.
- **Quota rotation**
- **Usage history**

Each provider has its own page with four sections:

- **Monitoring:** turn it on or off, connect it, and set the refresh interval.
- **Protection:** pause or block thresholds.
- **Display** lets you choose quota windows and the 5-hour burn-rate estimate (Classic, Weighted, or experimental Personalized).
- **Notifications:** reset alerts and sounds.

Changes apply immediately.

The burn-rate display uses recent 5-hour readings from the selected provider. Weekly quota shows the remaining amount, reset time and history.

### Choose quota windows for each provider

Open **Settings → [provider] → Display → Quota display**. The overlay, docked bars and tray follow the displayed provider, including during automatic rotation. Antigravity shows the active pool’s limits. Older Argon readings remain available in history.

| Both | 5H only | Weekly only |
| --- | --- | --- |
| ![Both windows](docs/quota-display/both.png) | ![5H only](docs/quota-display/fiveHourOnly.png) | ![Weekly only](docs/quota-display/weeklyOnly.png) |

**Auto** is the default for new installations. It shows both placeholders until the first usable reading, then shows the windows the provider reports. If a window disappears while the other is still available, it stays visible for two fresh readings and hides on the third. It returns immediately when reported again. If both percentages are missing, the layout stays in place. A failed refresh keeps the last reading.

**Both**, **5H only** and **Weekly only** keep a fixed layout. If the selected window is unavailable, the tooltip includes the other percentage when known. A striped bar and `--%` mean unknown. A red endpoint and `0%` mean exhausted. A missing reset time shows `--h --m` independently.

**Weekly-only subscriptions.** Local Codex and DSH show the valid weekly window even if you previously selected 5H only. The app checks the reported windows and plan name. An empty 5H placeholder on GPT Pro no longer triggers a warning. Genuine 5H readings still count toward protection. Stale data, unknown accounts and delivery failures still trigger warnings.

On upgrade, each provider inherits **Both** if the old 5-hour toggle was on or **Weekly only** if it was off. Changing the display leaves monitoring, protection, notifications and history unchanged.

## Providers

### Codex

Reads quota from the local Codex app through its `app-server` (`account/rateLimits/read`). The overlay does not read or save `auth.json` and never modifies the Codex installation. It finds Codex on `PATH`, through the CLI, or in the Microsoft Store app; set `CODEX_CLI_PATH` to use another location.

**Pause Codex when quota runs low** is off by default. When 5-hour or weekly quota reaches its threshold (5% and 2% by default), the app finds active sessions for the current account and rechecks each one before requesting a pause. Near a threshold it checks every 15 seconds. You can edit both pause messages. Check the session to confirm that work stopped after a request was accepted.

### Claude Code

1. On the Claude page, click **Connect Claude Code**. This registers the bundled `claude-usage-bridge.exe` as Claude Code's statusline and adds two hooks to `~/.claude/settings.json` (honoring `CLAUDE_CONFIG_DIR`). The original file is backed up once as `settings.json.codex-overlay.bak`. Your existing statusline keeps working through the bridge, and **Disconnect** restores it.
2. Limits then arrive whenever you use the **terminal `claude` CLI** (Claude Code 2.1.80 or later, on a Pro or Max plan). The overlay can receive these status line readings without reading Claude credentials or making a network request.
3. To get readings while you use the desktop app or IDE extensions, turn on **Read limits live with your Claude login**. Regular polling queries the endpoint behind Claude Code's `/usage`, using the login the terminal CLI keeps in `~/.claude/.credentials.json`. Regular polls run at most once a minute. Closing the sign-in window or successfully renewing the login allows one immediate extra read. Toggling live reading preserves polling and renewal cooldowns. The token is read for each request and never stored, logged or sent anywhere else. The endpoint is undocumented and may change. Sign in once in a terminal with `claude` → `/login`, because the desktop app keeps its own login to itself.

Claude Code renews its login on its own. When the overlay finds it expired, it asks Claude Code to renew it, by running `claude plugin list` and then `claude doctor`, at most every ten minutes. This uses no quota, and the overlay never writes the credentials. Every sign-in also has a final end date, set when you sign in, after which only `/login` helps. The overlay warns about three days ahead. Once the date has passed, it marks the overlay with an amber badge, dims the last reading, and shows a notification telling you to run `/login`. When Claude Code ends a login itself, recording `loginEnded` in the credentials (for example at its time limit), the overlay reports the sign-in as expired at once and does not try to renew it.

Whenever a new sign-in is needed, an **Open sign-in window** button appears under **Claude Code connection**. It runs `claude auth login` in a console window of its own, where you finish signing in together with your browser. When the window closes, the overlay reads your limits again right away. The overlay only starts the command and never handles the login itself.

**Block Claude Code requests when quota runs low** makes the hooks refuse new prompts and tool calls while either quota is at or below its threshold, and Claude Code shows the reason. Hooks match the current account and organization. They allow requests if the identity is uncertain to avoid blocking a new account with an old reading.

Disconnect before uninstalling, or Claude Code keeps calling the removed bridge.

Turn on **Observe prompt cache** in Claude settings. With the Claude Code 2.1.251 or later statusline connected, it shows each recent main conversation's cache state, estimated expiry, and cache tokens read or written in the last response. Observation uses local statusline data and sends no keep-alive messages.

### Antigravity

By default the overlay reads limits live from the Antigravity CLI (`agy /usage`). Choose a **Quota pool**:

- *Auto* follows the active model.
- *Gemini*
- *Argon*
- *Third-Party (Claude / GPT)*

**Connect Antigravity** installs the bundled `antigravity-usage-bridge.exe`, which captures quota from the statusline and adds a `PreInvocation` hook. With that hook, **Block Antigravity requests when quota runs low** stops new model requests at the threshold. AI Credits can be shown when Antigravity reports them.

### MiniMax Code

Sign in to the Windows desktop client for China and turn on **Settings → MiniMax Code → Monitor this provider**. Monitoring defaults to off on new installs and upgrades. QuotaMaestro finds the desktop data folder automatically. To override it, set `MINIMAX_USAGE_DATA_DIR` to the actual `.minimax` folder. Open MiniMax Code to renew an expired login.

The overlay uses the existing 5-hour, weekly and credit columns. With credits visible, CR shows purchased credits and BCR shows bonus credits. ∞ marks an unlimited window, which never triggers a reset notification or pause. If the credit lookup fails, quota still updates.

**Automatic pause** is a separate switch. Set thresholds and edit the message under Protection before turning on **Request a pause in MiniMax Code when quota is low**. The defaults are 5% remaining for 5 hours and 2% for the week. Either threshold can trigger a request, using unrounded values. If only the 5-hour quota is low, recognized M4 and DeepSeek V4.1 Flash sessions are skipped. If the older standalone overlay is running, enable pause in only one app.

- Pause requires the MiniMax Code Diagnostic Sidecar on `127.0.0.1`, port `18492` by default. An existing connection works as is. Monitoring alone does not require the sidecar.
- Each eligible, visible, running chat gets at most one attempt per low-quota period. The app rechecks the session and login before delivery. Check the original chat if delivery is uncertain. Messages may consume quota and can start a follow-up turn if a chat finishes during delivery.
- The default message asks the chat to pause and schedule one continuation. `{resumeAt}` expands to one minute after the latest triggered reset in UTC. The chat decides whether to pause and resume. QuotaMaestro never approves prompts, forcibly stops work or restarts the client.

<details>
<summary>Setting up a local sidecar if needed</summary>

Only enable this diagnostic interface if you need pause and trust other programs on the computer. For compatible clients, set the following Windows user environment variables before startup. Reopen MiniMax Code and QuotaMaestro when convenient.

| Variable | Value |
| --- | --- |
| `MAVIS_ELECTRON_ENABLE_DIAGNOSTIC_SIDECAR` | `1` |
| `MAVIS_ELECTRON_DIAGNOSTIC_PORT` | `18492` or a custom local port |
| `MAVIS_ELECTRON_DIAGNOSTIC_MANIFEST` | Absolute path to `sidecar-manifest.json` in the actual `.minimax` folder |

</details>

### DSH Codex subscription

With DSH monitoring on, the overlay finds a running DSH Desktop and sets up its bundled companion through Desktop's own CLI. It then reads the subscription quota. No manual plugin install or pairing is needed on the default Windows profile. If DSH has several subscription accounts, quota rotation shows them one at a time as A1, A2 and so on. You can turn this off in settings. Protection and history follow the active account only. From v1.12.9, enabling low-quota pause covers eligible active sessions on the current subscription. The app checks them again after a restart. Upgrades keep the switch and retire the previous selection list. Turn pause off for read-only monitoring. See the [DSH setup and limits](docs/dsh-subscription.md) and the [companion protocol](integrations/dsh-bridge/README.md).

### Weekly activation

This feature is off by default and separate from low-quota pause. Local Codex and DSH each use a dedicated session. Only one of those two rules can be active at a time. Antigravity requires an existing workspace and session. Select the target again after an account, effective pool or CLI path change. Editing a message after rollover does not send it retroactively. Delivery consumes quota. Check the original conversation before retrying an uncertain delivery.

## Usage history

Open **Usage history** from the tray menu, the overlay's right-click menu, or Settings. For each provider it shows:

- a timeline of the last 24 hours to 90 days, as remaining or used quota, with resets and gaps marked;
- daily consumption;
- a table of past quota windows: peak use, whether the limit was hit, how long it took, and how much was left unused at the reset.

Readings stay on this computer. In Settings → Usage history you can stop recording, clear the history, or choose how long to keep it: three months, six months, one year, or everything (the default).

## Data and privacy

All settings and state live in `%LOCALAPPDATA%\CodexUsageOverlay\`. Usage history is in its `history\` subfolder, with one file per provider per month. Custom sound files stay where you picked them.

The overlay sends no telemetry. These features may use the network.

- **Local tools.** The overlay uses local tools such as Codex, the Antigravity CLI and DSH to read quota for enabled providers. Those tools may contact their own services. If you enable weekly activation, the corresponding tool sends the configured message to the selected session when the rule matches.
- **MiniMax Code.** When monitoring is on, the Rust backend reads the active desktop login to request quota and optional credit details from MiniMax. The overlay never saves the login token or passes it to the webview or sidecar. The delivery ledger `minimax-pause-state.json` stores hashed login and session identifiers, quota cycles and delivery status.
- **Claude live reading.** This is off by default. When enabled, the overlay requests usage data from Anthropic.
- **App updates.** Automatic checks are on by default. Both automatic and manual checks contact this project's GitHub Releases. Choosing to install an update or enabling automatic installation also downloads the update package.
- **Antigravity CLI installation.** Opening settings or switching pages does not download the CLI. Only clicking the download button or retrying a failed installation requests Google's official manifest and downloads the CLI from Google Cloud Storage. The overlay verifies the digest and signature before installing it.

## Development

You need Node.js 22, a current stable Rust toolchain, and the Windows prerequisites for Tauri.

```powershell
npm ci
npm test
npm run build
cargo test --manifest-path src-tauri/Cargo.toml --workspace --locked
npm run tauri dev
```

Releases are built, signed and published by the **Release overlay** GitHub workflow when a `v` tag is pushed. See [RELEASING.md](RELEASING.md) for the steps and [CHANGELOG.md](CHANGELOG.md) for the release history.

## License

[MIT](LICENSE). The provider logos come from Simple Icons (Claude, CC0) and LobeHub Icons (OpenAI, MIT) and are trademarks of their owners.

Feedback: septwind@agent.qq.com
