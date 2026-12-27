# Contributing

```sh
cargo test --workspace                  # everything that needs no server
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings

tests/kit/setup.sh                      # builds llama-server and tiny models in .kit/
cargo test --test matrix -- --ignored   # live tests with llama-server
tests/kit/setup-unseen.sh               # downloads templates that are used in no other test
cargo test --test unseen -- --ignored   # compares the checks with an independent count
tests/kit/setup-ollama.sh               # downloads Ollama to .kit/, on Linux x64 only
cargo test --test ollama -- --ignored   # live tests with Ollama
tests/kit/setup-models.sh               # downloads three small real models to .kit/, 1.4 GB
cargo test --test models -- --ignored   # live tests with these models

npm ci && npm run build && npm test     # the packages; needs `cargo build` first
```

The live tests start a real server for every fault and expect exactly the right findings, and none for a healthy setup.
They need no graphics card. The kit takes about 500 MB, plus 400 MB for Ollama. It needs Git, CMake, a C++ compiler and
Python 3, and for Ollama also curl, tar and zstd. `LMCHECK_KIT` names a kit in another folder.

To add a check:

1. Create a file in `crates/core/src/checks/` with a `CHECK` constant and a `run` function. Copy the closest existing
   one.
2. Add it to `CHECKS` in `crates/core/src/checks/mod.rs`, after any check that finds its cause.
3. If it needs something new from the server, add it to the `Engine` trait and to both engines. If no existing fix fits,
   add one to `Remedy`, and its text to `fix` of both engines.
4. Add a live case with the fault to `tests/matrix.rs` or `tests/ollama.rs`, and a healthy case that could be mistaken
   for it.
5. Record the replies of the server for the tests that run without one: add a case to `tests/recorded/cases.rs`, run
   `cargo run -p lmcheck-core --example record -- <case>`, and test it in `tests/recorded.rs`. A new request in an
   existing check needs its recordings made again.
6. Give the check a topic in `crates/cli/src/topics.rs`. Add it to the table above, to the expected output in
   `tests/command_line.rs` and to the changelog.
7. Run the sweep, `cargo run --release -p lmcheck-core --example sweep`, and look at every new finding.

A check should report only what it can show. If there is another harmless explanation, it needs a lower level or does not
belong here. [Planned checks](docs/planned-checks.md) describes the next ones.
