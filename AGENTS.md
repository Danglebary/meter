# meter

A Rust binary with two subcommands on one core: `meter statusline` renders Claude Code's status line from the JSON Claude Code sends on stdin, and `meter report` measures Claude Code's token usage and cost over its transcripts, for one session or a range. `README.md` says what it is for; `meter --help`, generated from `src/message.rs`, is the grammar.

The engineering style guide at `~/.claude/CLAUDE.md` governs. This file states only what is specific to this repository.

## Decisions

meter records its decisions in the Histra ledger, in a stream of its own in the machine's shared store, which `.histra/config.json` names. `histra` runs from the `PATH`. Before acting on a design claim or raising a row, read what the ledger holds: `histra guide reading/existing`.

## Running things

`just check` is the gate and must stay green: `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings` under the lint table in `Cargo.toml`, and `cargo test`. The recipes run inside the flake's shell, entering `nix develop` themselves unless `METER_SHELL` shows they already stand in it. `just meter <arguments>` runs the binary from the tree.

The toolchain is pinned once, in `rust-toolchain.toml`, which both the flake and CI's rustup read.

CI also builds the flake's package on Linux. It compiles from the file set `flake.nix` lists, so a file the manifest names outside `src/` joins that set.

Transcripts are read through `claude-code-transcript`, a git dependency in `Cargo.toml` pinned to a release tag. Moving the pin moves its `outputHashes` entry in `flake.nix`: the first `nix build` after the move fails and prints the hash to write.

## Releases

Raise `version` in `Cargo.toml` and merge to `main`. `.github/workflows/release.yml` publishes a release when the version has no release yet and builds nothing otherwise. Once it publishes, it sends Danglebary/dotfiles an `input-released` repository dispatch carrying the input name, the version, and the released commit, with the `DOTFILES_TOKEN` secret. Archives are named by target alone, so `releases/latest/download/meter-<target>.tar.gz` resolves to the newest build.

## Shape

`src/lib.rs` is the functional core and does no IO: the argument grammar (`cli`), every message (`message`), the exit codes (`exit_code`), the restart commands (`restart`), which reads the value of `METER_RESTART_COMMANDS` for the status line and the report both, the status line (`statusline`), which reads Claude Code's input field by field, parses git's porcelain output, counts business days, decides which spend reading starts the day, and renders the lines, and the report (`report`), which places the range in time, selects transcripts by where they sit in the store, takes each line as the shared transcript parser reads it, folds a call's records into the call, prices it, and renders the report as text or JSON. `src/main.rs` is the shell: it reads stdin, the clock, the environment, git under a bound, the day's spend snapshot, and the transcript store under `~/.claude/projects` through the shared parser's walk and line reader, hands them to the core, prints, and maps outcomes to exit codes. A new decision goes in the library with a unit test; `main.rs` holds wiring, which `tests/cli.rs` covers against the built binary in scratch directories.

The lint table denies `unwrap`, `expect`, `panic!`, indexing, slicing, string slicing, `as` casts, and unchecked arithmetic. A programmer error crashes through `assert!` or `unreachable!` with a message; arithmetic goes through `checked_*` with a `let ... else { unreachable!(..) }`, and slicing through `.get(..)`.

## Tests

A test is a function named `when_<operation>_then_<result>` in a module named `given_<input>`, and each test file opens with its goal and method as a `//!` comment. Each case asserts on a returned value, or on the exit status and streams of the built binary.
