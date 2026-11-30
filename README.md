# zaratul

Runs an agent harness's model work across several backends at once: Claude Code, DSH, any ACP agent, each request
routed by alias to a configured instance, with one event stream, one typed report and the harness's policy enforced or
refused. Domain-neutral: a harness embeds the config section, builds requests and reads events.

Status: the repo and its gate; the crates come milestone by milestone ([docs/DESIGN.md](docs/DESIGN.md)).

## Develop

`nix develop` for the toolchain and tools (or any Rust stable with clippy and rustfmt), then `nix flake check`: the gate
(fmt, clippy pedantic `-D warnings`, doc, tests, ast-grep rules, taplo, cargo-deny, and a check that no crate names an
application).

## License

MIT OR Apache-2.0, at your option.
