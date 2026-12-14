# Package managers

This page is for the maintainer keeping hotswap's Homebrew formula up to date: the token it needs, how the
workflow runs, and what the formula does. Homebrew is the only package manager hotswap publishes to;
Windows and Linux users without Homebrew use the install scripts or the archives on the GitHub release.

When you publish a release, the **Publish to Homebrew** workflow (`.github/workflows/publish-homebrew.yml`)
updates the formula `hotswap` in `farhadzaidi/homebrew-tap`. It calls
[ship](https://github.com/farhadzaidi/ship)'s `publish-homebrew.yml`, which renders the formula from
`packaging/homebrew/hotswap.rb.template` and the release's `SHA256SUMS`, checks it with `brew style` and
`brew audit`, and pushes `Formula/hotswap.rb` with the `PACKAGE_PUBLISHING_TOKEN` secret. Without the
secret, it renders and checks the formula, then skips publishing, with a notice that names the secret.

## The formula

It installs the binary from the release's archives: the universal one on any Mac, and the x86_64 or
aarch64 one on Linux. People install it with:

```sh
brew install farhadzaidi/tap/hotswap
```

Homebrew installs the binary only, into its own folder. Setting hotswap up writes the hooks into the apps'
settings and registers the background service, in the home folder, which a formula can't touch from
Homebrew's sandbox. So the formula's caveats ask for `hotswap install`. Run by its name, hotswap is
Homebrew's `bin/hotswap` link, and `install` points the hooks and the service at that link, which keeps its
path across upgrades (the spec's `INST-02`). After each `brew upgrade hotswap`, `hotswap install` again
restarts the daemon with the new version; until then the old one keeps running, and `hotswap doctor` says
it's another version. To remove it, `hotswap uninstall` alone takes the setup down and then runs `brew
uninstall hotswap` itself, seeing from its own path that it's in Homebrew's Cellar. The formula's test
checks that `hotswap --version` prints `hotswap <the formula's version>`.

## The publishing token

A fine-grained personal access token that can write to the tap and nothing else, the same one every
project that publishes to the tap uses:

1. GitHub → Settings → Developer settings → Personal access tokens → Fine-grained tokens → Generate new
   token. **Repository access:** only `farhadzaidi/homebrew-tap`. **Permissions:** Contents, read and
   write. Expiration up to a year; note the date, since publishing stops when it expires.
2. Save it as a secret of this repository: `gh secret set PACKAGE_PUBLISHING_TOKEN -R farhadzaidi/hotswap`.

## How it runs

- **Publishing a release** runs it. Publishing a draft counts; creating one doesn't.
- **Pre-releases** are skipped: the formula only gets stable versions.
- **By hand**, from the Actions tab or the command line, with a tag and a dry-run switch that's on unless
  you turn it off. A dry run renders and checks the formula, prints it in the log, and pushes nothing. Run
  it with `dry_run=false` to retry a failed run or catch up after setting the token.

  ```sh
  gh workflow run publish-homebrew.yml -R farhadzaidi/hotswap -f tag=v0.1.0 -f dry_run=true
  ```

GitHub runs the workflow as it is in the tagged commit, so a change to the template shows from the next
release. To fix the published formula now, edit it in the tap.

To render it yourself, from a checkout of ship beside this one:

```sh
gh release download v0.1.0 -R farhadzaidi/hotswap --pattern SHA256SUMS --dir target/release-files
TEMPLATE=packaging/homebrew/hotswap.rb.template OUTPUT=target/packages/hotswap.rb VERSION=0.1.0 \
  SUMS=target/release-files/SHA256SUMS \
  CHECKSUMS=$'SHA256_MACOS=hotswap-{version}-macos-universal.tar.gz\nSHA256_LINUX_ARM64=hotswap-{version}-linux-aarch64.tar.gz\nSHA256_LINUX_X86_64=hotswap-{version}-linux-x86_64.tar.gz' \
  ../ship/actions/render-template/render.sh
```

## Setup, once

1. The tap: a public repository `farhadzaidi/homebrew-tap` with at least one commit. If it doesn't exist
   yet: `gh repo create farhadzaidi/homebrew-tap --public --add-readme --description "Homebrew tap"`.
2. [The publishing token](#the-publishing-token).
