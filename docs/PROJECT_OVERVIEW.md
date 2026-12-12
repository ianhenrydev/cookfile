# Cookfile — Project Overview

> **Name:** Cookfile, named after build manifests like `Makefile`, `Dockerfile` and `Brewfile`. Free on crates.io, npm and PyPI as of 2026-12-12. Still to check: GitHub org and domains.
> **Status:** Pre-build. Open source from the first commit (MIT OR Apache-2.0). Phase 0 spec lives in [`PHASE_0_SPEC.md`](./PHASE_0_SPEC.md).
> **Last updated:** 2026-12-12

---

## 1. One-liner

An open-source, MCP-first recipe and meal-planning backend: a "recipe site for engineers" that you mostly use *through your AI agent of choice*, with a tiny, fast, ad-free web UI for the moments you're away from the chat (the grocery aisle, the stove).

## 2. Problem

Today's meal-planning workflow (Claude + `meal-planner` skill + Google Docs + Todoist + web search) works, but:

- **Recipes are unstructured.** Google Docs holds prose. Nothing can scale, search by ingredient, or merge ingredients across recipes.
- **There is no memory of what we actually ate.** The agent can't reason about variety ("we've had tacos twice this month") or favorites without being told.
- **Household rules live in a skill file**, not in data that any agent or UI can read.
- **The shopping list is built by hand-ish LLM reasoning** each week, with no canonical ingredients, no staples awareness, and no aisle grouping.
- **Recipe websites are hostile**: ads, life stories before the recipe, no structured data.

## 3. Landscape (as of Dec 2026)

The "no recipe connector exists" assumption is no longer true. Relevant players:

| Category | Examples | Notes |
|---|---|---|
| Claude directory connectors | Recipe-Clipper, Cookmarks, Bite, Mostly Recipes | Closed, commercial recipe-box apps with MCP bolted on |
| Publisher connectors | Love & Lemons | Read-only catalog + MCP Apps carousel; no account needed |
| ChatGPT apps | Pantry Persona, Instacart | Pantry Persona ≈ this idea as a commercial product (recipes, plans, lists, pantry, nutrition, Instacart handoff). Instacart has in-chat checkout |
| Self-hosted OSS | Mealie, Tandoor (+ community MCP servers) | Heavy apps; MCP is an add-on, often CRUD-mirror style (one Mealie server exposes ~45 tools) |
| Formats | Cooklang, schema.org `Recipe` | Cooklang is a plain-text, open, human + machine readable recipe markup with a Rust parser |

**Positioning:** not "first," but **"the open one."** The gap is the intersection of:

1. Open source (MIT/Apache), self-hostable from the *same binary* that runs the hosted instance
2. MCP-native by design (task-shaped tools, not a REST mirror)
3. Plain-text recipes you own (Cooklang), exportable to a git repo at any time
4. Free to run, because the user's AI subscription pays for all LLM work
5. Fast, text-first, ad-free UI

## 4. Core insight: we store *state*, not recipes

The host model is already an unlimited, free recipe generator. What it *cannot* do on its own:

- **Remember** the household: saved/tested recipes, cook history, ratings, rules, staples
- **Share** a live shopping list between two people's phones
- **Structure** recipes: scaling, unit conversion, timers, cross-recipe ingredient merging

Everything we build should strengthen one of those three. Corollary: **the server never calls an LLM at runtime.** It is a small CRUD + parsing service over SQLite. That is what makes "free and cheap to host" realistic.

## 5. Design principles

1. **Agent first, human second, but both first-class.** The planner works in chat; the shopper works in the web UI. Design for both personas.
2. **Task-shaped tools.** ~10–12 tools that map to jobs ("build the shopping list"), not tables.
3. **Plain text is the source of truth for recipes.** Cooklang text is stored verbatim; everything else is derived and rebuildable.
4. **One binary, one SQLite file.** Self-host = hosted. No microservices, no queue, no cache tier.
5. **No photos, no ads, no tracking.** Text-first is the brand and the cost control.
6. **Fail loudly to the agent.** Parse errors and rule conflicts come back as clear tool errors/warnings the model can fix.
7. **Boring tech where it doesn't matter, sharp tech where it does.** Rust for the server; HTML + a sprinkle of JS for the UI.
8. **Open source from the first commit.** Design docs, code, and decisions happen in the public repo. Dual-licensed MIT OR Apache-2.0 (the Rust ecosystem default).

## 6. Personas

| Persona | Primary surface | Needs |
|---|---|---|
| **Planner** | Claude / ChatGPT (MCP) | Fast weekly planning, variety, respects rules, one-shot list generation |
| **Shopper** | Phone web UI (PWA) | Aisle-grouped list, big tap targets, live sync, works on bad signal |
| **Cook** | Phone/tablet web UI or chat | Clean steps, scaling, timers, screen stays awake |
| **Self-hoster** (Phase 2+) | CLI + Docker | Single binary, env config, backups, export |

## 7. Architecture (target state, end of Phase 3)

```mermaid
flowchart LR
  subgraph Clients
    A[Claude / ChatGPT / any MCP host]
    B[Phone browser / PWA]
  end

  subgraph Cookfile["Cookfile (single Rust binary)"]
    M["/mcp — Streamable HTTP<br/>tools + ui:// resources"]
    W["/ — server-rendered HTML<br/>+ SSE for live list"]
    C[core: Cooklang parse, scaling,<br/>ingredient normalization, list merge]
    S[(SQLite)]
  end

  AS[Managed OAuth provider<br/>Phase 2+]
  L[(Object storage<br/>Litestream backups)]

  A -- OAuth bearer --> M
  B -- session cookie --> W
  M --> C --> S
  W --> C
  S -. continuous replication .-> L
  A -. auth flow .-> AS
  M -. verify tokens .-> AS
```

**Shared views:** each UI view (shopping list, recipe card, week grid) is a single HTML template rendered both as a normal page (`/list`) and as an MCP Apps `ui://` resource for in-chat rendering (Phase 3).

## 8. Tech stack

| Concern | Choice | Why |
|---|---|---|
| Language | Rust | Single static binary, low memory, Cooklang parser available, fun |
| HTTP | `axum` + `tower-http` | De-facto standard, plays well with `rmcp` |
| MCP | `rmcp` (official Rust SDK), Streamable HTTP transport | Spec-current; remote connectors need HTTP, not stdio |
| Recipe format | Cooklang via the `cooklang` crate | Open spec, plain text, ingredients/cookware/timers/metadata |
| DB | SQLite (`sqlx`), FTS5 for search | Zero-ops, one file, fast enough for far beyond hobby scale |
| Templates | `maud` (or `askama`) | Compile-time checked HTML, no JS build step |
| Client JS | Vanilla JS (≤ a few KB), maybe htmx | Checkbox sync, wake lock, offline queue only |
| Backups | Litestream → S3-compatible storage (R2 / B2) | Continuous, cheap, point-in-time restore |
| Hosting | One small VM or Fly machine + volume | ~$0–6/mo; identical to self-host |
| Auth (Phase 0–1) | Static per-user tokens | Household-only; no OAuth needed yet |
| Auth (Phase 2+) | Managed OAuth provider (CIMD-capable) as authorization server; Cookfile is resource server only | Never hand-roll an authorization server |

### Hosting options considered

- **A. Single VM / Fly machine + SQLite + Litestream (chosen).** Simplest, cheapest, and identical to self-host.
- **B. Cloudflare Workers + D1 (rejected).** Free but tight (10 ms CPU, daily row limits enforced since Sept 2026, 500 MB per DB on free), wasm constraints, and a different code path from self-host.

## 9. Auth & cost strategy

### Auth by phase
- **Phase 0–1:** One household. Static per-user bearer tokens generated by the CLI, stored hashed. Fallback "capability URL" (`/mcp/t/<token>`) for MCP clients that only accept a URL.
- **Phase 2+:**
  - MCP spec 2026-07-28: OAuth 2.1, Protected Resource Metadata (RFC 9728) required; **Client ID Metadata Documents (CIMD)** preferred; Dynamic Client Registration deprecated (back-compat only).
  - Cookfile is an OAuth **resource server**; a managed provider is the **authorization server**. Passwordless (magic link / passkeys).
  - **Public, read-only catalog tools require no auth.** Personal tools require a token.
  - Household invites via share link.
  - Self-host mode keeps static tokens.

### Cost controls
- No runtime LLM calls (user's AI pays).
- No image hosting.
- Per-household storage quota; per-token rate limits; caps on public recipe submissions.
- If costs grow: GitHub Sponsors, or the Cooklang model (free OSS + optional paid hosted sync). **No ads, no affiliate links.**

## 10. Recipe sourcing strategy

1. **Household recipes (Phase 0):** migrate existing Google Docs recipes; save new ones from chat via `save_recipe`.
2. **Curated seed catalog (Phase 2):** ~200–300 staples.
   - Pipeline: LLM generate → Cooklang parse → validate units/canonical ingredients → automated safety checks (internal temps, plausible quantities) → human review.
   - **"Tested" badge** only for recipes actually cooked by a human. This is the differentiator a model can't fake.
3. **Organic growth:** users' agents import recipes from URLs/photos/ideas. Store ingredients + *re-written* steps + source link; never store scraped instruction prose. (Ingredient lists are generally not copyrightable in the US; creative instruction text can be. Get a legal review before launching a public catalog.)
4. **Community sharing:** private by default; opt-in to publish.

## 11. Phases

Effort estimates are rough, in "focused weekends" (~10–12 h each), given a demanding day job.

### Phase 0 — Dogfood the backend (replace Google Docs)
**Goal:** Prove a structured backend beats Docs for our own household.
**Scope:**
- Rust server, SQLite, Cooklang storage
- 10 MCP tools: household profile, recipe search/get/save, plan get/set, cook log + history, naive plan ingredient aggregation
- Static token auth
- Minimal read-only web pages (week plan, recipe view) for cooking from a phone
- Migrate Google Docs recipes; update `meal-planner` skill to use the tools
- **Keep Todoist** for the shopping list (skill pushes aggregated ingredients there)

**Out:** shopping list storage, OAuth, public catalog, MCP Apps UI, offline.
**Also in Phase 0:** the public repo exists from the first commit, with licenses, README, CONTRIBUTING, CODE_OF_CONDUCT, SECURITY, and issue/PR templates. Development happens in the open; it just isn't marketed yet.

**Exit criteria:** 2+ weeks of real planning with no Google Docs; all existing recipes migrated; planning feels faster/better (subjective, but write it down).
**Effort:** ~2–3 weekends. Full detail: `PHASE_0_SPEC.md`.

### Phase 1 — The shopping list (replace Todoist)
**Goal:** The shopper can use Cookfile in the store.
**Scope:**
- `build_shopping_list` with real merging: canonical ingredients, alias table, unit conversion (volume↔weight via density, counts), "close enough" rules, staples exclusion, aisle grouping
- `update_list` tool (add/check/uncheck/remove ad-hoc items)
- Mobile-first list page: big tap targets, live sync between devices via SSE, optimistic updates
- PWA: installable, offline checkbox queue (Service Worker + IndexedDB), replays on reconnect
- Cook mode: step-by-step view, Screen Wake Lock, inline timers
- Second user (shopper) on the household
- LLM-assisted alias learning: unmatched ingredients surfaced to the agent, which proposes mappings that are saved once

**Out:** public users, OAuth.
**Exit criteria:** 2+ weeks of grocery runs using only Cookfile; no Todoist; shopper prefers it.
**Effort:** ~3–4 weekends.

### Phase 2 — Go public (hosted instance + launch)
**Goal:** Anyone can connect Cookfile to Claude/ChatGPT for free, or self-host.
**Scope:**
- Repo is already public (since Phase 0). Add: `docker run` quickstart, tagged releases with binaries, self-host guide, CLI for self-host admin
- OAuth via managed provider (CIMD + PRM), passwordless login, household invites
- Public catalog: `household_id IS NULL` recipes, unauthenticated read tools
- Seed catalog pipeline + "tested" badges
- Quotas, rate limits, abuse controls, account deletion & full export (Cooklang zip)
- Privacy policy / ToS (plain language)
- Submit to Claude connector directory; ChatGPT app submission
- Ship the `meal-planner` skill alongside as a Claude plugin (skill + connector)

**Out:** paid tiers.
**Exit criteria:** directory listing live; 3+ external households using it; self-host docs verified on a clean machine.
**Effort:** ~4–6 weekends.

### Phase 3 — In-chat UI (MCP Apps)
**Goal:** The same views render inside Claude/ChatGPT.
**Scope:**
- Expose list, recipe card, and week grid as `ui://` resources linked from tool `_meta.ui.resourceUri`
- Reuse Phase 1 templates; postMessage bridge for checkbox interactions
- Graceful text fallback when host lacks MCP Apps support

**Exit criteria:** Plan-a-week → check-off-list flow works end-to-end inside Claude and ChatGPT.
**Effort:** ~2–3 weekends.

### Later / maybe
- Nutrition (USDA FoodData Central mapping)
- Pantry inventory
- Grocery handoff (Instacart etc.), only if it can be done without affiliate tracking
- Git sync: two-way mirror of recipes to a repo of `.cook` files
- `.menu` file export for Cooklang ecosystem compatibility

## 12. Non-goals

- Ads, affiliate links, engagement tricks
- Photos and video hosting
- A full-featured SPA / React frontend
- Runtime LLM features on our servers
- Social network features (follows, comments, feeds)

## 13. Risks

| Risk | Likelihood | Impact | Mitigation |
|---|---|---|---|
| Scope creep (sync, offline, auth) | High | High | Phase gates with explicit exit criteria; Phase 0/1 are valuable even if Phase 2 never ships |
| Time (demanding job) | High | Medium | Small phases; dogfood value at every step |
| Auth security once public | Medium | High | Managed AS; Cookfile only verifies tokens; security review before Phase 2 launch |
| Ingredient merging quality | Medium | Medium | Canonical table + aliases + LLM-proposed mappings stored once; measure unmatched rate |
| Public catalog abuse/spam | Medium | Medium | Private by default, submission caps, manual review for "featured" |
| Secrets or personal data committed to the public repo | Medium | High | `.gitignore` for configs/DBs; tokens only in env; enable GitHub secret scanning + push protection |
| Copyright on imported recipes | Low–Med | Medium | Store facts + rewritten steps + source link; legal review pre-launch |
| Platform shifts (MCP spec, directory rules) | Medium | Low–Med | Track spec versions; thin MCP layer over core |
| Crowded market | High | Low | Goal is utility + OSS, not revenue |

## 14. Open questions

- Name: Cookfile is chosen. Still to claim: GitHub org (`cookfile`), domain (`cookfile.dev` / `.com` / `.app`), and the crate/npm/PyPI names.
- Should a literal `Cookfile` (household manifest: servings, rules, staples, aisle order) live at the root of an exported recipe repo, Brewfile-style?
- ~~License~~ **Decided:** MIT OR Apache-2.0 dual license, no CLA (inbound = outbound). Chosen because hosted forks are not a threat to a project that isn't trying to make money, and it matches Rust ecosystem norms.
- Should the public catalog be a separate SQLite DB (cleaner quotas/backups) or the same DB with `household_id IS NULL`?
- Measurement units: store as written + normalized metric internally, render per household preference?
- Which managed OAuth provider (CIMD support, free tier terms, data residency)?
- Do we want `.cook` files on disk as a mirror from day one (nice for git) or only export-on-demand?
