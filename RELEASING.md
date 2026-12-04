# Publishing a Tauri release / 发布 Tauri 版本

GitHub Actions builds release assets from the tagged source. The Windows CI run for the source commit is the compilation and automated-check gate; published packages come from the Release workflow. Local builds are optional diagnostics. Preview versions are numbered, `X.Y.Z-preview.N`, tagged `vX.Y.Z-preview.N`, and do not replace the latest stable release.

Generate a Tauri updater key once with `npm run tauri -- signer generate --write-keys <private-key-path>`. Put the public key in `src-tauri/tauri.conf.json` and store the private key as the GitHub Actions secret `TAURI_SIGNING_PRIVATE_KEY`. Keep the private key outside the repository. If the key is password-protected, also set `TAURI_SIGNING_PRIVATE_KEY_PASSWORD`.

GitHub Actions 从标签对应的源码生成发布附件。先确认源码提交的 Windows CI 成功；本机构建可用于辅助排查，正式附件由发布流程生成。

Each release has its own app version, because `latest.json` carries it and the updater installs only a higher one: `1.5.0-preview.1` < `1.5.0-preview.2` < `1.5.0`. A preview that reused the stable version would never be offered to the previous preview, nor the stable release to it.

1. Update the app version in `package.json`, `package-lock.json` (the root version and the root package entry), `src-tauri/Cargo.toml`, `src-tauri/Cargo.lock`, `src-tauri/tauri.conf.json`, `release-channel.json`, and `src/version.ts`. The last one is the frontend constant behind the settings-window badge and the tray menu, so a release that skips it ships an installer that shows the previous version. `src/version.test.ts` fails when the locations drift apart. The two frontend tests that assert the rendered version (`SettingsView.test.tsx`, `TrayMenuView.test.tsx`) read that constant instead of a hardcoded string, so they need no manual update. Windows Installer accepts only numeric versions, so a preview also sets `bundle.windows.wix.version` in `tauri.conf.json` to `X.Y.Z.N` (`1.6.0-preview.1` → `1.6.0.1`); a stable release removes it or sets `X.Y.Z`. The version test checks this too.
2. Commit and push the source branch (`main`), then confirm that its Windows CI run passed `npm test`, `npm run build`, and `cargo test --manifest-path src-tauri/Cargo.toml --locked`. Do not tag a failed or incomplete CI commit.
3. Record pending native installation, upgrade and recovery checks in the release notes before tagging. For v1.12.1 and subsequent migration work, the six native package checks follow publication. Source CI, signed assets and independent data-safety checks remain release gates.
4. Create a draft GitHub Release for the intended tag and source commit before running the tag workflow. The workflow requires a draft and a successful main-branch CI run for the exact tagged commit, pins both build jobs to that commit, and never publishes the draft. If the tag event runs before the draft exists, create the draft and rerun the failed workflow. Then tag the exact CI-verified commit with `v` plus the app version. Packaging fails when they differ:

```powershell
git tag -a v1.6.0-preview.1 -m "v1.6.0-preview.1"
git push origin v1.6.0-preview.1
```

5. The **Release overlay** workflow builds each architecture natively on its own runner: x64 on `windows-latest` and ARM64 on `windows-11-arm`. Each build job installs dependencies, runs the frontend/Rust tests, builds NSIS and MSI installers, packages the standalone executable into a ZIP, and runs `Build-TauriRelease.ps1 -Arch x64|arm64`, which refuses binaries of the other architecture, verifies ZIP contents against the source executable and documentation, and writes that architecture's `latest.json` and SHA256 checksums. The publish job runs only when both builds pass; `Merge-TauriRelease.ps1` combines them into one `latest.json` with the `windows-x86_64-*` and `windows-aarch64-*` platforms and one `SHA256SUMS.txt`, re-checking every hash, and the verified set is uploaded to the pre-existing draft. The app's updater picks the platform entry of its own architecture, so an x64 copy running under emulation on an ARM64 PC keeps updating to x64.
6. For a preview, mark the draft as a prerelease and ensure it will not become latest. After the workflow succeeds, verify the installers, signatures, portable ZIP, checksums, and `latest.json`, then publish the draft separately. A rerun reuses an existing asset only if GitHub reports the same SHA-256 digest; missing or different digests and unexpected assets fail. The workflow rejects a Release observed as already published; operators must not publish a draft concurrently with an upload.

When creating the draft, set its release body from `docs/releases/<tag>.md` when available, or generate appropriate release notes. Include preview limitations and migration changes before publishing.

Before uploading assets, the publish job verifies all six updater packages against the public key in `tauri.conf.json`. Each package must match its manifest signature and sidecar, its authenticated version must match the manifest and app version, and every manifest URL must exactly match the publishing repository, tag and expected asset name. The verifier takes the repository and tag as explicit arguments; this check does not establish cross-repository serialization or prove that the public entry points select the intended release.

The earlier repository migration published bridge `v1.11.2` and destination `v1.11.3`; the [migration acceptance matrix](docs/migration-acceptance.md) preserves the historical draft and verification record. Future M / M′ releases follow the separate gates in the full migration plan.

`Build-TauriRelease.ps1` and `Merge-TauriRelease.ps1` use the publishing repository for asset URLs. GitHub Actions passes its own repository explicitly. For a local bridge packaging check, pass `-ReleaseRepository SeptYagu/codex-usage-overlay` to both scripts. The run-time stable and preview endpoints for the bridge are set to `SeptYagu/quota-maestro`.

Expected assets for `v1.6.0-preview.1`:

- `codex-usage-overlay_1.6.0-preview.1_x64-setup.exe` and its `.sig`
- `codex-usage-overlay_1.6.0-preview.1_x64_en-US.msi` and its `.sig`
- `CodexUsageOverlay-v1.6.0-preview.1-Windows-x64.zip` and its `.sig`
- the same three packages and signatures with `arm64` in place of `x64`
- `dsh-codex-usage-overlay-bridge-<version>.tgz`
- `SHA256SUMS.txt`
- `latest.json`

Local packaging check:

```powershell
cargo build --manifest-path src-tauri/Cargo.toml --locked --release --bin claude-usage-bridge
npm run tauri -- build --ci --bundles nsis,msi
cargo build --manifest-path src-tauri/Cargo.toml --locked --release --bin codex-usage-updater
.\scripts\Build-TauriRelease.ps1 -Tag v1.6.0-preview.1
```

The NSIS and MSI bundlers install every Cargo binary that exists at bundle time, including `claude-usage-bridge.exe`, so build the bridge before `tauri build`. Do not also list it as a bundle resource: the MSI would install the same file from two components and fail WiX validation (ICE30). The portable ZIP contains `CodexUsageOverlay.exe`, `CodexUsageUpdater.exe`, `claude-usage-bridge.exe`, and the Chinese/English README files. It does not include a PowerShell launcher.

Preview releases are published as GitHub prereleases with `latest.json`. Installed copies only see them when "Include preview releases" is on, because the stable endpoint (`releases/latest`) never names a prerelease.

The draft and immutable-upload checks are only part of the full migration release gate. Cross-repository source provenance and serialization, controlled cutover and real-client recovery rehearsals in [the migration plan](docs/full-product-migration-plan.md) remain required before publishing M or M′. A draft check and an upload are separate GitHub operations; do not publish or edit the draft concurrently with a workflow.

The build reads `release-channel.json` from the checked-out source and uses its repository for both stable and preview discovery. The version must match Cargo, `legacy` must use `SeptYagu/quota-maestro`, and `migration` requires a distinct repository. Both architecture jobs build the verified source commit. The publication workflow accepts only `legacy` pending cross-repository coordination and migration acceptance. Older tags and manual GitHub operations follow their own controls.

Run `./scripts/Test-LegacyDiscovery.ps1 -ExpectedVersion <stable-version>` to check both legacy discovery repositories. The script expects `v1.11.2` in the original repository and the specified version in `quota-maestro`. It checks the stable and preview manifests' six asset URLs and reproduces the published `v1.11.1` and `v1.11.3` preview selection rules against each repository's first 30 releases. This read-only check covers discovery and URLs. Signature verification and native upgrades have separate gates. Repeat the check immediately before and after a coordinated cutover because the requests are independent.

From a checkout that declares the migration version and successor repository, pass `-MigrationVersion <M> -SuccessorRepository <owner/repo> -SuccessorVersion <version>` as well. The check requires a higher stable successor discoverable through both of its public endpoints, downloads its six packages, and verifies them against the key embedded in M. Use the current legacy version as `-ExpectedVersion` before cutover and M after cutover. The check makes no release changes. Coordinated draft upload and promotion remain separate.
