# Project rules

These rules apply to each change in this repository from a person or from an agent.
[docs/architecture.md](docs/architecture.md) gives the facts, the decisions, and the rules.
[docs/adr/](docs/adr/) holds the design records, and [docs/live-checks.md](docs/live-checks.md)
tells how to run the live checks.

## Language

Write all text in ASD-STE100 Simplified Technical English. This rule applies to
documentation, code comments, doc comments, commit messages, and pull request text.

- Use approved words from the STE dictionary.
- Give each word only one meaning.
- Use only one word for each meaning.
- Use technical names where necessary, for example code identifiers, crate names, and commands.
- Write a maximum of 20 words in a procedural sentence.
- Write a maximum of 25 words in a descriptive sentence.
- Write only one instruction in each procedural sentence.
- Use the active voice.
- Use the simple present, the simple past, or the simple future tense.
- Do not use the `-ing` form as a verb or as a noun.
- Use the articles "a", "an", and "the" where you can.
- Do not put more than three nouns together.
- Write a maximum of six sentences in a paragraph, about one topic.
- Put a warning or a caution before the step that it applies to.
- Write instructions in the positive form. Use the negative form only for a prohibition.

## Attribution

Write commit messages and pull request text as a human author writes them. Add no AI
attribution anywhere in the repository. Add no `Co-Authored-By` trailer that names an AI
tool or model, no "Generated with" line, and no other mark. Remove that line if you find
one.

## Source rule

This repository is public, with the license `MIT OR Apache-2.0`. Each contributor obeys
these rules:

1. Copy no code, no test, and no recorded data from a private repository.
2. Design each change from public documents and from the facts of
   [docs/architecture.md](docs/architecture.md) section 1 only.
3. Make recorded data in live checks. Remove each secret, account name, and device serial
   number before a commit.
4. Keep the license notice of code from a public project. Add a row to
   [docs/source.md](docs/source.md).
5. Name no private host, no private device, and no private repository in any file.
6. Put no real token, real account name, device serial number, or real device ID in a
   committed file.
7. Make sure that no automatic test calls Roku.

## Layer rules

The workspace follows five layer rules from [docs/architecture.md](docs/architecture.md) section 3.1:

1. Only `rv-engine` starts or stops a device.
2. A surface adds no rule. It changes its input to engine operations.
3. `rce-client`, `rce-media`, and `rv-decode` depend on no workspace crate. They do not
   know the engine or a surface. They can use `rv-testkit` as a dev-dependency only.
4. The feature `gui` of `roku-vision` is on by default. A build without it has no window
   and no `wgpu`.
5. Each crate has `#![forbid(unsafe_code)]`, except `rv-decode`. In `rv-decode`, each
   `unsafe` block has a `SAFETY` comment.

## Gates

The five gates of [docs/architecture.md](docs/architecture.md) section 5 are:

1. `cargo fmt --all --check`
2. `cargo clippy --workspace --all-targets --locked -- -D warnings`
3. `cargo nextest run --workspace --locked`
4. `RUSTDOCFLAGS="-D warnings" cargo doc --workspace --no-deps --locked`
5. `cargo deny check` and `cargo machete`

[scripts/gates.sh](scripts/gates.sh) runs all five gates. `scripts/gates.sh --fast` runs
gates 1 to 3. Each change passes the full gates before it merges. The Linux gates need the
FFmpeg libraries (`libavcodec` version 60 to 62).

In `.github/workflows/ci.yml`, Linux runs all five gates, and macOS runs gates 1 to 3
([docs/adr/0004-windows-tests-cross-build.md](docs/adr/0004-windows-tests-cross-build.md)).
A second Linux job cross-compiles the Windows tests into a nextest archive and runs
Windows `clippy`. A Windows job runs that archive with `cargo-nextest` and no Rust build.
In tests, use the run-time helpers of `rv-testkit` in place of direct
`env!("CARGO_MANIFEST_DIR")`, `env!("CARGO_BIN_EXE_<name>")`, or `env!("CARGO")` paths.

## Build rule

CAUTION: Run each long build or test under nice and timeout, with at most 16 jobs on a
shared build host.

Example:

```sh
CARGO_BUILD_JOBS=16 NEXTEST_TEST_THREADS=16 nice -n 19 timeout 30m scripts/gates.sh
```

A lower job count is correct when other builds run on the same host. The toolchain comes
from [rust-toolchain.toml](rust-toolchain.toml). Do not change the toolchain file in a
feature change.

## Work method

For each large change, write the design and the task list first. Each task has one
concern and about one commit. Examine the result of each task before you start the next
task.

## Dependencies

Add a dependency only when the code uses it, so `cargo machete` stays clean.
[deny.toml](deny.toml) permits only licenses that agree with `MIT OR Apache-2.0`. Code
from a public project keeps its license notice and gets an entry in
[docs/source.md](docs/source.md).
