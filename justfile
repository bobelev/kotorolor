set export

_:
    @just --fmt --unstable --quiet
    @just --list --unsorted

# Optimized binary in target/release. The release profile uses LTO, so this is slow
# (about 15 s here) and `cargo build` alone is the quick check.
[doc("release build")]
[group('build')]
build:
    cargo build --release

# Every test. The shell, widget and picker tests drive real bash and the real binary in a
# pty, so they need bash and take a few seconds each.
[doc("every test, unit and pty")]
[group('test')]
test:
    cargo test

# The checks CI would run: formatting and clippy over the tests too, warnings are errors.
[doc("fmt --check and clippy --all-targets -D warnings")]
[group('lint')]
lint:
    cargo fmt --check
    cargo clippy --all-targets -- -D warnings

[doc("format the code")]
[group('lint')]
fmt:
    cargo fmt

# Puts kotorolor in ~/.cargo/bin. Load the shell side from ~/.bash_profile with
# eval "$(kotorolor init bash)".
[doc("cargo install --path .")]
[group('build')]
install:
    cargo install --path .

# cccc prints the functions over the limits in cccc.toml itself, at any depth,
# one `path:line` line each (needs cccc 1.10.0). Its exit status is the gate's:
# 1 a limit exceeded, 2 it failed.
[doc("functions over the limits in cccc.toml, one line each")]
[group('lint')]
cccc:
    @cccc --violations --format simple .

# Archives in dist/ as aqua's github_release package expects them: kotorolor-v<version>-<target>
# .tar.gz, binary, README and LICENSE at the top, a .sha256 next to each. The version is Cargo.toml's.
# Linux links with rust-lld (.cargo/config.toml), so this needs only rustup. About 4 min cold,
# mostly LTO.
[doc("release archives for every target in dist/")]
[group('release')]
dist:
    #!/usr/bin/env bash
    set -euo pipefail
    tag="v$(cargo pkgid | sed 's/.*[#@]//')"
    targets=(aarch64-apple-darwin x86_64-apple-darwin aarch64-unknown-linux-musl x86_64-unknown-linux-musl)
    rustup target add "${targets[@]}" >/dev/null 2>&1
    rm -rf dist
    mkdir dist
    for t in "${targets[@]}"; do
        cargo build --release --locked --target "$t"
        name="kotorolor-$tag-$t"
        # COPYFILE_DISABLE keeps macOS tar from adding ._ metadata files.
        COPYFILE_DISABLE=1 tar -czf "dist/$name.tar.gz" -C "target/$t/release" kotorolor -C "$PWD" README.md LICENSE
        (cd dist && shasum -a 256 "$name.tar.gz" >"$name.sha256")
    done
    ls -l dist

# Sets the package version in Cargo.toml and Cargo.lock and commits both alone, so
# `just release` can run right after a push.
[doc("set the version and commit it: just bump 0.3.0")]
[group('release')]
bump version:
    #!/usr/bin/env bash
    set -euo pipefail
    if [[ ! $version =~ ^[0-9]+\.[0-9]+\.[0-9]+$ ]]; then
        echo "want x.y.z, got $version" >&2
        exit 1
    fi
    old="$(cargo pkgid | sed 's/.*[#@]//')"
    if [[ $old == "$version" ]]; then
        echo "already $version" >&2
        exit 1
    fi
    if ! git diff --quiet HEAD -- Cargo.toml Cargo.lock; then
        echo "Cargo.toml or Cargo.lock has uncommitted changes: they would ride along" >&2
        exit 1
    fi
    # The package's version is the only one at the start of a line: dependencies use tables.
    perl -pi -e 's/^version = "[^"]*"/version = "$ENV{version}"/ if !$done && /^version = / && ($done = 1)' Cargo.toml
    cargo update --workspace --offline --quiet
    git commit --quiet -m "chore: release v$version" -- Cargo.toml Cargo.lock
    echo "$old -> $version, committed. Push, then just release"

# `just bump x.y.z`, push, then run this. GitHub makes the tag on
# the pushed HEAD, so a local tag is not needed (git fetch --tags brings it).
[doc("build dist/ and publish it as GitHub release v<version>")]
[group('release')]
release:
    #!/usr/bin/env bash
    set -euo pipefail
    tag="v$(cargo pkgid | sed 's/.*[#@]//')"
    if ! git diff --quiet HEAD; then
        echo "uncommitted changes: the archives would not match $tag" >&2
        exit 1
    fi
    if ! git merge-base --is-ancestor HEAD origin/main; then
        echo "HEAD is not in origin/main: push it first, GitHub can only tag a commit it has" >&2
        exit 1
    fi
    if gh release view "$tag" >/dev/null 2>&1; then
        echo "$tag is already released: bump the version in Cargo.toml" >&2
        exit 1
    fi
    {{ just_executable() }} dist
    gh release create "$tag" dist/* --target "$(git rev-parse HEAD)" --title "$tag" --generate-notes
