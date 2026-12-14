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
7. After publication, confirm **Verify update discovery** passes for the published tag. Check the public release page and complete asset list separately, including the DSH companion and checksums. See [post-publication checks](#post-publication-checks) for troubleshooting.

When creating the draft, set its release body from `docs/releases/<tag>.md` when available, or generate appropriate release notes. Include preview limitations and migration changes before publishing.

Before uploading assets, the publish job verifies all six updater packages against the public key in `tauri.conf.json`. Each package must match its manifest signature and sidecar, its authenticated version must match the manifest and app version, and every manifest URL must exactly match the publishing repository, tag and expected asset name. The verifier takes the repository and tag as explicit arguments; this check does not establish cross-repository serialization or prove that the public entry points select the intended release.

The earlier repository migration published bridge `v1.11.2` (`SeptYagu/codex-usage-overlay`) and destination `v1.11.3` (`SeptYagu/quota-maestro`); the [migration acceptance matrix](docs/migration-acceptance.md) preserves the historical verification record, and [data-root-decision.md](docs/data-root-decision.md) records the decision to permanently retain `%LOCALAPPDATA%\CodexUsageOverlay` and legacy compatibility identifiers.

`Build-TauriRelease.ps1` and `Merge-TauriRelease.ps1` use the publishing repository for asset URLs. GitHub Actions passes its own repository explicitly. For a local bridge packaging check, pass `-ReleaseRepository SeptYagu/codex-usage-overlay` to both scripts. The run-time stable and preview endpoints for the bridge are set to `SeptYagu/quota-maestro`.

Expected assets for `v1.12.2`:

- `QuotaMaestro_1.12.2_x64-setup.exe` and its `.sig`
- `QuotaMaestro_1.12.2_x64_en-US.msi` and its `.sig`
- `QuotaMaestro-v1.12.2-Windows-x64.zip` and its `.sig`
- the same three packages and signatures with `arm64` in place of `x64`
- `dsh-codex-usage-overlay-bridge-<version>.tgz`
- `SHA256SUMS.txt`
- `latest.json`

Local packaging check:

```powershell
cargo build --manifest-path src-tauri/Cargo.toml --locked --release --bin claude-usage-bridge --bin antigravity-usage-bridge
npm run tauri -- build --ci --bundles nsis,msi
cargo build --manifest-path src-tauri/Cargo.toml --locked --release --bin codex-usage-updater
.\scripts\Build-TauriRelease.ps1 -Tag v1.12.2
```

Build both bridges before `tauri build`. The MSI and NSIS bundlers include existing Cargo binaries (do not also list them as bundle resources, or MSI fails WiX ICE30). The before-bundle hook prepares templates from the pinned Tauri CLI release and verifies their hashes. The portable ZIP provides `QuotaMaestro.exe`, the identical legacy `CodexUsageOverlay.exe` entry, `CodexUsageUpdater.exe`, `claude-usage-bridge.exe`, `antigravity-usage-bridge.exe`, and the two README files. It does not include a PowerShell launcher.

Preview releases are published as GitHub prereleases with `latest.json`. Installed copies only see them when "Include preview releases" is on, because the stable endpoint (`releases/latest`) never names a prerelease.

A draft check and an upload are separate GitHub operations; do not publish or edit the draft concurrently with a workflow.

The build reads `release-channel.json` from the checked-out source and uses its repository for both stable and preview discovery. The version must match Cargo, the channel kind must be `legacy`, and the repository must be `SeptYagu/quota-maestro`. Both architecture jobs build the verified source commit.

## Post-publication checks

[Verify update discovery](.github/workflows/update-discovery.yml) runs on GitHub's `release.published` event for stable releases and prereleases. It uses the default branch's verifier and public key with read-only permissions. Publishing remains a separate operator action.

The check queries the configured repository anonymously, using the same endpoints as installed clients.

- **Stable** follows `releases/latest`. Its download must match the tagged `latest.json` byte for byte.
- **Include preview releases** selects the highest semantic version with a matching manifest in the first 30 release results, including stable versions. The check fails if the newest published version lacks a valid manifest and the client would fall back silently.
- A newly published stable tag must reach stable. A newly published preview tag must reach the preview channel. Both channels can select the same stable version.
- The updater accepts an omitted or null `pub_date`. When supplied, it must be an RFC 3339 timestamp such as `2026-12-14T00:00:00Z`. The verifier checks this before upload and after publication.
- For each distinct target, the verifier checks all six Windows package URLs, downloads the packages and their `.sig` files, compares signatures with the manifest, and authenticates the bytes and signed versions against the public key in `src-tauri/tauri.conf.json`. It never runs the downloads.

The workflow retries twice at 30-second intervals to allow GitHub metadata and downloads to propagate. For a persistent failure, check the tag, prerelease and latest flags, public manifests, package names and signature sidecars. Rerun the failed job after resolving the cause. If publication did not trigger a run, use **Actions → Verify update discovery → Run workflow** and enter the expected channel versions.

Run the same checks locally with PowerShell 7 and Cargo. Both version pins are optional. Use the versions you expect to be publicly available, without a leading `v`.

```powershell
./scripts/Test-UpdateDiscovery.ps1 -ExpectedStableVersion 1.12.5 -ExpectedPreviewVersion 1.12.6-preview.2
./scripts/Test-UpdateDiscovery.ps1 -PublishedTag v1.12.6-preview.2
```

发布正式版或预览版后，请确认 **Verify update discovery** 工作流通过。它分别检查稳定通道和包含预览版的通道，并校验每个目标版本的六个 Windows 更新包及签名。若未触发，可在 Actions 中手动运行，分别填写预期版本号（不带 `v`）。仍需单独核对公开附件、DSH 配套包和校验文件。

### Optional migration diagnostic

`./scripts/Test-LegacyDiscovery.ps1 -ExpectedVersion <stable-version>` reproduces the historical repository migration check. It expects both channels to select the same stable version in each repository, including the original bridge at `v1.11.2`. A newer preview fails that assumption. Use this diagnostic only when investigating the migration. It is excluded from routine release checks.
