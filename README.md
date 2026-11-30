# zaratul

Runs an agent harness's model work across several backends at once: Claude Code, DSH, any ACP agent, each request
routed by alias to a configured instance, with one event stream, one typed report and the harness's policy enforced or
refused. Domain-neutral: a harness embeds the config section, builds requests and reads events.

Status: design only. See [docs/DESIGN.md](docs/DESIGN.md).

## License

MIT OR Apache-2.0, at your option.
