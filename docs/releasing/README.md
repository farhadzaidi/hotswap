# Releasing

This page is for the maintainer cutting a release: how a version of hotswap goes from `main` to a
GitHub release, what the release holds, and the secrets that sign the macOS build. After the release,
[Package managers](package-managers.md) covers the Homebrew formula, which installs from it.

## The short version

Releases are run by hand, from `main`. Nobody bumps the version in a commit of their own: the release run
does.

1. Actions → **Release** → **Run workflow**. Pick the bump (`patch`, `minor`, `major`), or type an exact
   **version** such as `0.1.0`, which overrides the bump (use that for the first release). Leave **Dry
   run** ticked, run it, and check the artifacts.
2. Run it again with **Dry run** unticked. Once every build passes, it commits "Release X.Y.Z" to `main`,
   tags it `vX.Y.Z`, and drafts a GitHub release with every file.
3. Replace the draft's generated notes with what changed for people who use hotswap, and press
   **Publish release**. Publishing starts the Homebrew update.

From the command line:

```sh
gh workflow run release.yml -R farhadzaidi/hotswap -f version=0.1.0 -f dry-run=true   # the first release
gh workflow run release.yml -R farhadzaidi/hotswap -f bump=patch -f dry-run=true     # later ones
gh workflow run release.yml -R farhadzaidi/hotswap -f bump=patch -f dry-run=false    # for real
```

Tell people in the notes to run `hotswap install` again after updating through Homebrew, so the daemon
restarts with the new version. The install scripts do it themselves.

## The version

`Cargo.toml`'s `[workspace.package]` version is the source of truth, and every crate takes it; `Cargo.lock`
holds it again for each crate. Both are listed under `version-files` in `.github/workflows/release.yml`. The
release run checks they agree, sets the new version for the build, and commits them only once everything
passed. A tag that already exists is refused.

## What the workflow does

The pipeline is [ship](https://github.com/farhadzaidi/ship)'s reusable `release.yml`, called at the commit
its `v1` tag pointed at, pinned by its full SHA so a moved tag can't change what runs with hotswap's
secrets. The caller passes only the secrets ship declares. To take a newer ship, put the commit
`git ls-remote https://github.com/farhadzaidi/ship refs/tags/v1` prints in both callers, after reading
what changed.

Its `build-matrix` names each build's machine and command, and ship packs the archive:

| Archive | Runner | Built by |
| --- | --- | --- |
| macOS, universal (Apple silicon and Intel) | `macos-15` | `tools/macos/build-release.sh`, which builds both architectures, joins them with `lipo`, and signs the result |
| Linux x86_64 | `ubuntu-22.04`, whose older glibc (2.35) lets the binary run on more distributions | `cargo build --release` |
| Linux aarch64 | `ubuntu-22.04-arm`, for the same reason | `cargo build --release` |
| Windows x64 | `windows-latest` | `cargo build --release` |
| Windows Arm64 | `windows-11-arm` | `cargo build --release` |

Every build uses the toolchain `rust-toolchain.toml` pins. A run:

1. works out the next version and checks the version files agree;
2. builds every platform with that version, each on its own machine, and packs its archive; on macOS it
   notarizes the signed binary;
3. adds the install and uninstall scripts from `tools/install/` and `tools/uninstall/`;
4. checks the files are exactly the expected ones, and writes `SHA256SUMS`;
5. only then commits "Release X.Y.Z" and tags it, pushing both at once, records [build
   provenance](https://docs.github.com/actions/security-for-github-actions/using-artifact-attestations) for
   every file, and creates a **draft** release.

A **dry run** does all of it, making the commit and the tag inside the job only: it pushes, attests, and
releases nothing, and leaves the archives and `SHA256SUMS` as the run's artifacts (`gh run download <run id> -R farhadzaidi/hotswap`). Do one before
every release, and after changing the workflows or `tools/macos/build-release.sh`.

A failed run changes nothing in the repository: fix the cause and run it again. If only the last job failed
after the push, rerun it from the run's page; it finds its own tag and carries on. Never move a tag after
its release is published.

**Hotfixes.** When `main` holds work that isn't ready, cut a branch from the last tag, bring the fix over,
and release from it (`release/*` branches may release):

```sh
git switch -c release/0.1 v0.1.0
git cherry-pick <the fix's commit>        # land it on main first
git push origin release/0.1
gh workflow run release.yml -R farhadzaidi/hotswap --ref release/0.1 -f bump=patch -f dry-run=false
```

## The release files

`{v}` is the version without the `v`. The names are fixed: the formula and the install scripts find files
by them.

| File | What it is |
| --- | --- |
| `hotswap-{v}-macos-universal.tar.gz` | The universal binary, signed and notarized, the README, LICENSE, NOTICE (the licence's additional terms), and THIRD-PARTY-NOTICES.md (the dependencies' licences), in a folder named like the archive |
| `hotswap-{v}-linux-x86_64.tar.gz`, `hotswap-{v}-linux-aarch64.tar.gz` | The Linux binary, the README, LICENSE, NOTICE, and THIRD-PARTY-NOTICES.md, the same way |
| `hotswap-{v}-windows-x64.zip`, `hotswap-{v}-windows-arm64.zip` | `hotswap.exe`, the README, LICENSE, NOTICE, and THIRD-PARTY-NOTICES.md, the same way |
| `install.sh`, `install.ps1` | The install scripts, which the download page runs from the latest release |
| `uninstall.sh`, `uninstall.ps1` | The uninstall scripts, which the README points to |
| `SHA256SUMS` | The SHA-256 of every file above |

### The install scripts

`install.sh` (macOS and Linux) and `install.ps1` (Windows) find the latest version from the name of the
macOS archive in `SHA256SUMS`, download the archive for the computer they run on, check it against
`SHA256SUMS`, and put hotswap at `~/.local/bin/hotswap`, or `%LOCALAPPDATA%\Programs\hotswap\hotswap.exe`,
in place of the copy there, if any. They ask that copy for its version with `hotswap --version`, to say
`Updated hotswap 0.1.0 → 0.2.0`, or that it's already up to date, with nothing to download. When the folder
isn't on `PATH`, `install.sh` asks before adding one marked line to the shell's startup file, and
`install.ps1` adds it to the user's `Path`.

Then they run `hotswap install` from there, which points the hooks and the background service at that
path, so one command sets everything up, and an update restarts the daemon with the new binary.
`run_setup` in `install.sh` and `$RunSetup` in `install.ps1` turn that off for
everyone; `--no-setup` (`-NoSetup`) skips it for one run. They leave a copy from Homebrew to
`brew upgrade`.

`uninstall.sh` and `uninstall.ps1` find the installed hotswap and run `hotswap uninstall`, passing
`--purge` only when given it. That one command removes everything, the program included, the way it was
installed: the install scripts' copy with the `PATH` line or entry they added, or Homebrew's with `brew
uninstall hotswap` (the spec's `INST-04`).

Test the shell scripts in the Linux container, never on your own machine:

```sh
tools/linux/check.sh tools/install/test.sh
```

It builds the binary, makes two releases from it in a folder laid out as GitHub's, and runs the scripts in
throwaway homes against them, through `HOTSWAP_RELEASES_URL`, with a stand-in `brew` for a copy from
Homebrew. The PowerShell scripts, and `hotswap uninstall` removing itself on Windows, have no automated
test yet; try them on a Windows test machine.

## Signing the macOS build

A real release fails unless the binary is signed with a Developer ID identity and notarized. It matters
more than usual here: hotswap reads the Claude desktop app's safe-storage item in the Keychain as itself,
and the Keychain trusts a program by its signature. A Developer ID signature is the same for every
release, so "Always Allow" lasts across updates; an ad hoc one changes with each build, and macOS would ask
again after every update. A bare binary can't be stapled, so Gatekeeper checks its notarization online the
first time it runs from a browser download; `curl` and Homebrew don't mark it for that check.

ship imports the certificate into a keychain of the build's own, and `tools/macos/build-release.sh` signs
with it, with the hardened runtime and a secure timestamp, as `dev.hotswap`. These repository secrets
(Settings → Secrets and variables → Actions) need a paid Apple Developer Program membership:

| Secret | What it holds |
| --- | --- |
| `MACOS_CERTIFICATE_P12` | The Developer ID Application certificate and its private key, as a base64 `.p12` |
| `MACOS_CERTIFICATE_PASSWORD` | The password the `.p12` was exported with |
| `MACOS_INSTALLER_CERTIFICATE_P12` | The Developer ID Installer certificate; hotswap signs nothing with it, so it's optional |
| `APPLE_TEAM_ID` | The team's ten-character ID, which picks its identity from the `.p12` |
| `APP_STORE_CONNECT_KEY_ID`, `APP_STORE_CONNECT_ISSUER_ID` | The App Store Connect API key's ID and its issuer's |
| `APP_STORE_CONNECT_KEY_P8` | The API key's `.p8` file, base64-encoded |
| `RELEASE_TOKEN` | Optional: a token that may push to a protected `main`. Without it, the workflow's own token pushes |

The certificates and the key serve every app of the team; set them from where you keep them without
printing them, such as `base64 < cert.p12 | tr -d '\n' | gh secret set MACOS_CERTIFICATE_P12 -R
farhadzaidi/hotswap`. The macOS job's summary says whether a run signed and notarized.

Windows builds are unsigned. A download through a browser may get a SmartScreen warning; `install.ps1`
downloads with PowerShell, which doesn't.

## Checking a download

```sh
sha256sum --check --ignore-missing SHA256SUMS     # on macOS: shasum -a 256 --check --ignore-missing SHA256SUMS
gh attestation verify hotswap-0.1.0-linux-x86_64.tar.gz --repo farhadzaidi/hotswap
```

The second shows the file was built by this repository's release workflow, from the tagged commit.
