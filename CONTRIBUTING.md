# Contributing to Cookfile

Thanks for your interest! Cookfile is early (pre-alpha), so the most useful contributions right now are **ideas, questions, and feedback on the design docs**.

## Ways to help

- **Discuss the design.** Read [docs/PROJECT_OVERVIEW.md](docs/PROJECT_OVERVIEW.md) and [docs/PHASE_0_SPEC.md](docs/PHASE_0_SPEC.md) and open an issue with questions or suggestions.
- **Report bugs** (once there is code) with the bug report template.
- **Propose features** with the feature request template. Please explain the problem first, then the solution.
- **Send pull requests.** For anything bigger than a typo or small fix, open an issue first so we can agree on the approach.

## Project principles

Before proposing a feature, check it against these. They are deliberate:

1. Agent first, human second, but both first-class.
2. Task-shaped MCP tools, not CRUD mirrors. We aim for a small tool count.
3. Cooklang text is the source of truth for recipes.
4. One binary, one SQLite file. Self-host equals hosted.
5. No photos, ads, or tracking.
6. No LLM calls on the server.

## Development

You need stable Rust; `rust-toolchain.toml` selects it, with rustfmt and clippy. SQLite is bundled, so there's nothing else to install.

```sh
cargo test
cargo run -- household create --name "Dev household" --tz America/New_York   # prints the household ID
cargo run -- user add --household <household-id> --name Me                  # prints a token, once
cargo run -- serve                                                           # http://127.0.0.1:8080/healthz
```

The MCP endpoint is `/mcp` with the token as a bearer token, or `/mcp/t/<token>` for clients that can't set headers. For example, to connect Claude Code:

```sh
claude mcp add --transport http cookfile http://127.0.0.1:8080/mcp --header "Authorization: Bearer <token>"
```

Canonical ingredients and their aliases live in `seed/ingredients.toml`. `cargo test` checks it (known aisles, no name or alias claimed twice), and `migrate` and `serve` apply new entries automatically.

By default the server listens on `127.0.0.1:8080` and stores data in `./cookfile.db`. To change that, copy `cookfile.example.toml` to `cookfile.toml` (git-ignored) or set `COOKFILE_<SECTION>_<KEY>` environment variables, e.g. `COOKFILE_DATABASE_PATH`.

Before you open a PR, these must pass (CI runs the same):

```sh
cargo fmt --all --check
cargo clippy --all-targets -- -D warnings
cargo test
```

To build and run the container image:

```sh
docker build -t cookfile .
docker run -p 8080:8080 -v cookfile-data:/data cookfile
docker run --rm -v cookfile-data:/data cookfile household list
```
- New behavior comes with tests; MCP tool changes come with updated tool descriptions and docs

## Pull requests

- Keep PRs focused: one change per PR.
- Use clear commit messages. [Conventional Commits](https://www.conventionalcommits.org) (`feat:`, `fix:`, `docs:`) are preferred but not required.
- Update docs when behavior changes.
- Fill in the PR template.

## Licensing of contributions

Cookfile is dual-licensed under MIT OR Apache-2.0. By submitting a contribution, you agree that it is licensed under the same terms, as described in the License section of the [README](README.md). There is no CLA.

## Conduct

Participation in this project is covered by our [Code of Conduct](CODE_OF_CONDUCT.md).
