# Releasing & packaging

Phase 0 of the porting plan: get prebuilt binaries into testers' hands without
them needing a Rust toolchain.

## One-time setup (this isn't a git repo yet)

```sh
git init
git add -A
git commit -m "Initial commit"
gh repo create GW_TUI --source=. --public --push   # or set a remote manually
```

The CI (`.github/workflows/ci.yml`) then runs build+test on every push, and the
release workflow (`.github/workflows/release.yml`) fires on version tags.

## Cutting a release

**The version lives in `Cargo.toml`, not the git tag** — and in two other places
that must agree with it. The `.deb` version comes from `[workspace.package].version`,
the tarballs are named from the tag, and `packaging/PKGBUILD`'s `pkgver` decides
*which tag's source* Arch users build. Tag `v0.1.1` without bumping `Cargo.toml`
and the `.deb` still says `0.1.0`; leave `pkgver` behind and `makepkg -si` silently
builds an old release. Use the helper script so they can't drift:

First write the release notes: a `## X.Y.Z — YYYY-MM-DD` section at the top of
`CHANGELOG.md`, committed with the work (rename the `## Unreleased` section, where
changes collect between releases). `release.yml` publishes that section as
the GitHub release's notes (plus a compare link), and `release.sh` refuses to run
without it. `packaging/release-notes.sh X.Y.Z` prints exactly what will be published.

```sh
packaging/release.sh 0.1.1     # checks the notes, bumps Cargo.toml + PKGBUILD,
                               # syncs Cargo.lock, commits, tags
git push && git push origin v0.1.1
```

It refuses to run on a dirty tree, and it *bumps then commits* — so don't bump the
version by hand first, or its commit finds nothing to do and `set -e` aborts before
tagging. If the version is already committed, skip the script and just tag:
`git tag -a vX.Y.Z -m "Release X.Y.Z — headline"` (existing tags are annotated).

<details><summary>Doing it by hand instead</summary>

1. Set `version` in the root `Cargo.toml` (`[workspace.package]`).
2. Set `pkgver` in `packaging/PKGBUILD` to match, and reset `pkgrel=1`.
3. `cargo update --workspace` to sync `Cargo.lock` (keeps `--locked` builds happy).
4. `git commit -am "Release vX.Y.Z"`, then `git tag -a vX.Y.Z`.
5. `git push && git push origin vX.Y.Z`.

Step 2 is the one that gets forgotten — it was missed for three consecutive
releases, leaving `pkgver` at 1.0.0 while the crate reached 1.0.4. Nothing errors
when it's wrong; Arch users just quietly get an old version.

</details>

3. `release.yml` builds these and attaches them (+ `.sha256`) to a GitHub Release
   named after the tag:
   - `x86_64-unknown-linux-gnu` — smallest, needs glibc 2.35+
   - `x86_64-unknown-linux-musl` — fully static, runs on any distro (hand this to
     testers when unsure)
   - `aarch64-unknown-linux-gnu` — Raspberry Pi 4/5 etc.
   - **`lubeshop_<ver>_amd64.deb`**, **`lubeshop_<ver>_arm64.deb`** — Debian/Ubuntu
     packages for PCs and 64-bit Raspberry Pi OS

   The `-gnu` tarballs and the `.deb`s are built in an Ubuntu 22.04 container on
   purpose: a binary needs at least the glibc it was built against, and building on
   the newer runner made 1.1.10 refuse to install on Debian 12. `deb-install` checks
   that both packages install and start there before anything is published.

   Each tarball contains the `lubeshop` binary + `README.md`. Testers just extract
   and run `./lubeshop`; the in-app **Tools** menu installs the external tools.

## Debian/Ubuntu package (.deb)

The `.deb` is configured in `crates/gwm-tui/Cargo.toml` under
`[package.metadata.deb]`. It installs `lubeshop` to `/usr/bin`, and marks the
Debian-packaged disk tools (`cpmtools`, `mtools`, `vice`) as **Recommends** so apt
offers them; the Python tools (gw, amitools) and unpackaged ones (AppleCommander,
HxC) are handled by the app's own distro-aware Tools menu.

Build it:

```sh
cargo install cargo-deb        # one-time
cargo deb -p gwm-tui           # → target/debian/lubeshop_<ver>_amd64.deb
```

Install / test it on Debian or Ubuntu:

```sh
sudo apt install ./lubeshop_0.1.0-1_amd64.deb   # pulls in the Recommends too
```

> **Build it on Debian/Ubuntu (or let CI do it).** On a non-Debian host (e.g. Arch)
> `dpkg-shlibdeps` isn't available, so the `Depends:` line comes out empty — the
> package still runs on a real Debian box (libc is always present) but won't
> declare its libc dependency. The release workflow builds the `.deb` on Ubuntu so
> that dependency is filled in correctly; prefer that artifact for distribution.

You can also trigger it manually from the Actions tab (`workflow_dispatch`) to
smoke-test the build before tagging.

## AUR package (Arch)

`packaging/PKGBUILD` builds `lubeshop` from the tagged source tarball. The wrapped
tools are `optdepends` (optional — the app installs them from its Tools menu), so
the base package is tiny.

To publish:

1. Edit `PKGBUILD`: set the `Maintainer` line and replace `GITHUB_USER` in `url`.
2. Push a matching `v$pkgver` tag (the `source=` URL points at it).
3. `updpkgsums` to fill the real `sha256sums` (or leave `SKIP`).
4. `makepkg --printsrcinfo > .SRCINFO`.
5. Test locally: `makepkg -si`.
6. Push `PKGBUILD` + `.SRCINFO` to an `aur/lubeshop` git remote.

`pkgver` and `pkgrel` are bumped for you by `release.sh` — they must match the
tag, because `source=` fetches `v$pkgver`'s tarball. A stale `pkgver` doesn't
error; it just builds the wrong release.

`.SRCINFO` is only needed to publish to the AUR, and isn't generated
automatically. If you do publish, add `makepkg --printsrcinfo > .SRCINFO` to
`release.sh` at the same time so that can't drift either.

## Not yet (later phases)

Windows/macOS targets get added to the release matrix once the platform work
lands (see the porting-phase notes). Native Windows especially needs the tool
availability spikes done first.
