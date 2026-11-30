# zaratul

Runs an agent harness's model work across several backends at once: Claude Code, DSH, any ACP agent, each request
routed by alias to a configured instance, with one event stream, one typed report and the harness's policy enforced or
refused. Domain-neutral: a harness embeds the config section, builds requests and reads events.

Status: `v0.1.0`: proto, router, process, session, testkit and the claude-code, dsh and acp drivers
([docs/DESIGN.md](docs/DESIGN.md)).

A harness takes the crates by tag:

```toml
am-backend-router = { git = "https://github.com/Allied-Mastercomputer/zaratul", tag = "v0.1.0" }
am-driver-claude-code = { git = "https://github.com/Allied-Mastercomputer/zaratul", tag = "v0.1.0" }
```

## Develop

`nix develop` for the toolchain and tools (or any Rust stable with clippy and rustfmt), then `nix flake check`: the gate
(fmt, clippy pedantic `-D warnings`, doc, tests, ast-grep rules, taplo, cargo-deny, and a check that no crate names an
application).

## License

MIT OR Apache-2.0, at your option.
