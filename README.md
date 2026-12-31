# meter

meter renders Claude Code's status line and measures Claude Code's token usage and cost, from one core. `meter statusline` reads the JSON Claude Code sends a status line on stdin and prints the line: the context in tokens, whether the prompt cache is warm or cold, and the account's usage or spend against its limit. `meter report` measures usage and cost over Claude Code's transcripts, for one session or a range, the same way every time.

`meter statusline` and `meter report` are built. Point Claude Code's status line at `meter statusline` in `settings.json`:

```json
"statusLine": { "type": "command", "command": "meter statusline", "refreshInterval": 60 }
```

It prints three lines: the directory, branch, and pull request; the model, effort, context in tokens, and whether the prompt cache is warm, with the minutes left, or cold; and the 7-day usage on a subscription limited by usage, or the session's, day's, and period's spend behind a gateway with a spend limit. A field Claude Code leaves out or sends malformed blanks its own segment and nothing else. Behind a spend limit, the day's first reading is kept in `$XDG_STATE_HOME/meter/spend-day.json`, `~/.local/state` by default.

`meter report` reads every transcript under `~/.claude/projects` and prints how many sessions, subagents, and calls it measured, their cost at list price by bucket, by thread and model, by model and effort, and by cache-write TTL, the main thread's calls by context size, how much context each session started with and how many calls it ran, how fast its context grew and from what, which calls rebuilt the prompt cache, by the gap they followed, each type of subagent, how many ran, and what one cost and ran on average, and what fills the main thread's context: each tool's results, Bash's by program, each kind of text and attachment, and the model's own output, priced by the re-reads every later call makes of them, and the restart turns that open a session, what one costs, and the context it leaves. `--cap <tokens>` prices the main threads as if each session restarted before a call passed that context, and names the most the cap would save. `--by week` and `--by model` split how fast the context grew, and from what, by the week a session began in or the model that ran most of its calls. `--since` and `--until` take a date or a timestamp and bound the records read, `--session` and `--project` narrow the transcripts, and `--format json` prints the same report for an agent; `meter --help` lists the flags.

A restart turn is one that takes work back up after a `/clear`, and it opens on a slash command of your own. Name those commands, separated by whitespace, in `METER_RESTART_COMMANDS`, through the `env` block of Claude Code's `settings.json`:

```json
"env": { "METER_RESTART_COMMANDS": "/resume-work" }
```

How fast the context grew is the tokens a main session added per call, per prompt, and per active hour, and the median calls, prompts, and minutes that the sessions reaching 300k took to get there. What it grew from is the startup context, the model's output, tool results, and everything else. A transcript gives no token count for a tool result, so its tokens are estimated from its characters. The results are listed by tool, and Bash's by the first program of each command, with the share held by results over 20,000 characters and by results repeating an earlier one word for word. No figure says how much work a session got done, since a transcript doesn't record it.

The status line shows the first as its hint once the prompt cache is cold, `/clear → /resume-work`, and the report counts the main sessions opening on any of them, directly or after a `/clear`. A word that is no slash command is named on stderr and left out. With no command named, the hint is `/clear` and the report prices no restart. The `env` block reaches only what Claude Code starts, so a report run from a terminal of your own takes the variable from that shell.

## Development

`just check` is the gate: the format check, clippy with every warning denied, and the tests. The toolchain is the one `rust-toolchain.toml` pins; the flake's shell provides it, and the recipes enter that shell themselves.

A release is cut by raising `version` in `Cargo.toml` and merging to `main`; the release workflow builds and publishes it.

## License

Licensed under either of the [Apache License, Version 2.0](LICENSE-APACHE) or the [MIT license](LICENSE-MIT), at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
