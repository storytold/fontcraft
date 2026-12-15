# Releasing FontCraft

A push to the `release` branch runs `.github/workflows/release.yml`. It calls the shared release
workflow in craft-common-actions, builds the installers, signs the ones it has keys for, and
creates or updates a **draft** GitHub Release named `FontCraft v<version>`. Nobody sees a draft
until a maintainer publishes it.

User-facing names say **FontCraft**; files, binaries and ids stay lowercase
(`fontcraft-<version>-<platform>-<arch>.<ext>`, `ai.storyteller.fontcraft`). The packaging
scripts are in `packaging/`.

## Cutting a release

1. **Bump the version** on `main`: `[workspace.package] version` in the root `Cargo.toml`, and
   `Cargo.lock` with it (`cargo update -w --offline`, or any build). Merge it through a PR.
2. **Fast-forward `release` to `main`** and push it. The workflow starts by itself.
3. **Wait for the draft.** When every job has finished (notarization is the slow part), the
   Releases page has a draft `FontCraft v<version>` with every artifact and `SHA256SUMS.txt`.
4. **Check it.** Install one build per platform and read the job summaries. A `::warning::` means
   a signing secret was missing and that artifact is unsigned.
5. **Publish** the draft in the GitHub UI. Publishing creates the `v<version>` tag. A version with
   a suffix (`0.2.0-rc.1`) is marked as a pre-release.

Pushing to `release` again before you publish rebuilds the same draft and replaces its assets.
Once a draft is published, the workflow refuses to touch that version again: bump it first.

## Test runs

- **Nightly dry run:** a scheduled run on `main` builds everything except macOS, signs nothing and
  creates no draft. It finds release-only breakage (packaging, Flatpak, FreeBSD) before release
  day.
- **By hand:** *Actions ▸ Release ▸ Run workflow*. On `release` it is a full run; on any other
  branch the signing jobs are refused by the `release` environment's branch rule and the draft is
  skipped.
- There is no version override: the shared workflow applies one with `cargo xtask version set`,
  and this repository has no xtask. Test a pre-release by setting `0.2.0-rc.1` in `Cargo.toml`.

## What gets built

| Platform | Artifacts |
|---|---|
| macOS 11+ (universal) | `.dmg`, signed and notarized |
| Windows 10+ (x64, x86, arm64) | `.msi` and `-portable.zip`, signed |
| Linux (x86_64, aarch64) | `.AppImage`, `.deb`, `.rpm`, `.tar.gz`, Flatpak |
| FreeBSD (x86_64, aarch64) | `.tar.gz` |

Not built yet: web, Arch Linux and Linux riscv64 (`has-web`, `has-arch` and `has-riscv64` in
`release.yml`). The first release has no Linux package signatures until `LINUX_SIGNING_KEY` exists.

## Secrets

The signing jobs and the draft job use the `release` environment. Its secrets: `APPLE_CERTIFICATE`,
`APPLE_CERTIFICATE_PASSWORD`, `KEYCHAIN_PASSWORD`, `APPLE_ID`, `APPLE_PASSWORD`, `APPLE_TEAM_ID`
(macOS signing and notarization); `AZURE_TENANT_ID`, `AZURE_CLIENT_ID`, `AZURE_CLIENT_SECRET`,
`AZURE_SIGNING_ENDPOINT`, `AZURE_SIGNING_ACCOUNT`, `AZURE_CERT_PROFILE` (Windows signing through
Azure Artifact Signing); `LINUX_SIGNING_KEY` (optional: an ASCII-armored OpenPGP secret key without
a passphrase, for the Linux packages and `SHA256SUMS.txt`).

**Fonts:** every job checks out [craft-fonts](https://github.com/storytold/craft-fonts) at the
commit pinned in `release.yml` and builds with `CRAFT_FONTS_DIR` and `CRAFT_FONTS_REQUIRED=1`. Bump
the pin together with `ci.yml`.
