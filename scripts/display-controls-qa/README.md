# Display controls browser QA

Run one entry at a time from the repository root with Node, installed project dependencies, Playwright and Microsoft Edge. Each entry starts a loopback Vite server and renders production React components and CSS with offline Tauri effects. Vite starts at port 1427 and selects the next available port if it is busy. Each run uses its own server URL.

```powershell
node scripts/display-controls-qa/check.cjs
node scripts/display-controls-qa/multi-provider.cjs
node scripts/display-controls-qa/carousel.cjs
node scripts/display-controls-qa/percentage-grid.cjs
node scripts/display-controls-qa/settings-navigation.cjs
node scripts/display-controls-qa/tray-viewport.cjs
```

All entries accept an external Playwright module directory and `--smoke`. Smoke keeps the first value of each sampled dimension, preserving mandatory fixtures. Each run fails on page errors, failed script loads, zero cases or a failed assertion. Reports under ignored `output/` describe the most recent run of each entry.

```powershell
node scripts/display-controls-qa/check.cjs C:\path\to\node_modules\playwright --smoke
```

| Entry | Full | Smoke | Coverage | Output directory |
| --- | ---: | ---: | --- | --- |
| check | 1480 | 28 | 1152 expanded layouts, 16 weekly pills, 32 overlay settings, 224 protection settings and 56 protection menus | display-qa |
| multi-provider | 448 | 8 | 256 provider switches by mouse, Enter or Space and 192 settings pages with control reachability, translations and overflow checks | multi-provider-qa |
| carousel | 672 | 26 | 512 capsules with rotation on/off, 128 edge bars with provider logos and 32 interval sliders including range, translated accessible name and reachability | carousel-qa |
| settings-navigation | 192 | 8 | Provider navigation, focus below sticky header, sidebar text, monitoring and 23% transparency | settings-navigation |
| percentage-grid | 1152 | 6 | Four edges, light/dark, 100%/175%/250%, one/two quotas, grid on/off and partial/full/7%/1%/zero/unknown readings and the hollow 0% marker | percentage-grid |
| tray-viewport | 6 | 2 | Light/dark at 100%/150%/175%; menu contracts before the window resizes, and its last row remains reachable in a short viewport | tray-viewport |

The navigation suite uses 1, 1.75 and 2.5 at 760×500 and 960×700. Settings include 760×500 and all four locales (en-US, zh-CN, zh-Hant, ru-RU). Protection checks cover armed, low, accepted but unconfirmed, bridge failure, retry, quota failure and stale states with details open and closed.

## Overlay size reference

`node scripts/display-controls-qa/check.cjs --bounds` runs just the 1152 expanded cases. It checks layout and clipping, skips comparison to the committed reference and writes measured maxima to `output/display-qa/overlay-bounds.json`. The 48 rows group by provider, layout, resolved quota mode, burn rate and credits. Dimensions are normalized for the app zoom. A smoke run produces only a subset.

Inspect the changes before updating `scripts/display-controls-qa/overlay-bounds.json`. Only use a full measurement. Run the regular check again to compare live dimensions against that file. The Rust dock regression reads the committed reference directly. CI running that regression does not regenerate measurements in Edge.

These checks simulate DPI in Edge. WebView2 sizing, native tray installation, mixed-monitor transitions and live hover capture require a separate desktop smoke test.
