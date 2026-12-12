# Cookfile

**An open-source, MCP-first recipe and meal-planning backend. A recipe site for engineers.**

You plan meals by talking to the AI agent you already use (Claude, ChatGPT, or any MCP client). Cookfile keeps the parts your agent can't: your recipes as structured plain text, what you planned, what you actually cooked, your household's rules, and the shopping list. A tiny, fast, ad-free web UI covers the moments you're away from the chat, like the grocery aisle or the stove.

> **Status: pre-alpha.** The server runs all ten of its MCP tools: recipes, household profile and rules, the meal plan, the shopping list, and cooking history. The web recipe pages and deployment are still to come. We're building [Phase 0](docs/PHASE_0_SPEC.md) in the open. Star or watch the repo to follow along.

## Why

- **Recipe websites are hostile.** Ads, life stories, and no structured data.
- **AI agents are great at generating recipes but have no memory** of what your household likes, cooked last week, or already has in the pantry.
- **Existing recipe connectors are closed.** Cookfile is open source, self-hostable, and stores your recipes in a plain-text format you own.

## How it works

```
 Your AI agent ──MCP──▶ ┌────────────────────────────┐
                        │  cookfile (one Rust binary)│
 Your phone ──HTTPS──▶  │  recipes · plans · history │──▶ SQLite
                        │  rules · shopping list     │
                        └────────────────────────────┘
```

- **MCP first.** About ten task-shaped tools ("plan the week", "build the shopping list"), not a REST mirror.
- **No LLM on the server.** Your agent does the thinking; Cookfile stores state. That keeps hosting nearly free.
- **Recipes are [Cooklang](https://cooklang.org) text.** Diffable, portable, and exportable to a folder of `.cook` files at any time.
- **One binary, one SQLite file.** The binary that runs the hosted instance is the same one you self-host.
- **Text first.** No photos, no ads, no tracking.

## Roadmap

| Phase | Goal |
|---|---|
| **0: Dogfood** | Recipes, plans, history, household rules over MCP; minimal web views |
| **1: Shopping list** | Smart ingredient merging, live-synced mobile list, offline PWA, cook mode |
| **2: Hosted instance** | OAuth, public recipe catalog, connector directory listings, self-host docs |
| **3: In-chat UI** | MCP Apps views for the list, recipes, and the week |

Details: [Project overview](docs/PROJECT_OVERVIEW.md) · [Phase 0 spec](docs/PHASE_0_SPEC.md)

## Built on Cooklang

Cookfile uses the open [Cooklang](https://cooklang.org) recipe format and its Rust parser. Cookfile is an independent project and is not affiliated with or endorsed by the Cooklang project.

## Contributing

Ideas, issues, and discussion are welcome now. Code contributions will be easier once the Phase 0 skeleton lands. See [CONTRIBUTING.md](CONTRIBUTING.md).

## Security

Please don't open public issues for security problems. See [SECURITY.md](SECURITY.md).

## License

Licensed under either of

- Apache License, Version 2.0 ([LICENSE-APACHE](LICENSE-APACHE) or <https://www.apache.org/licenses/LICENSE-2.0>)
- MIT license ([LICENSE-MIT](LICENSE-MIT) or <https://opensource.org/licenses/MIT>)

at your option.

Unless you explicitly state otherwise, any contribution intentionally submitted for inclusion in the work by you, as defined in the Apache-2.0 license, shall be dual licensed as above, without any additional terms or conditions.
