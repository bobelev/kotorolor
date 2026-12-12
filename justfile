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
