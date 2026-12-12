# Cookfile — Phase 0 Spec: Dogfood the Backend

> **Parent doc:** [`PROJECT_OVERVIEW.md`](./PROJECT_OVERVIEW.md)
> **Status:** Ready to build
> **Target effort:** ~2–3 focused weekends
> **Last updated:** 2026-12-12

---

## 1. Goal

Replace Google Docs as the recipe store for one household, and give the planning agent structured memory (recipes, plan, history, household rules), so we can answer one question with real usage:

> **Does a structured MCP backend make weekly planning meaningfully better than skill + Google Docs + Todoist?**

Todoist stays as the shopping list in Phase 0. The agent pulls an aggregated ingredient list from Cookfile and pushes it to Todoist like today.

## 2. Scope

### In scope
- Public GitHub repo from the first commit: dual MIT/Apache-2.0 licenses, README, CONTRIBUTING, CODE_OF_CONDUCT, SECURITY, issue/PR templates, these docs
- Single Rust binary: MCP server (Streamable HTTP) + minimal read-only web pages + admin CLI
- SQLite storage with migrations; Cooklang text as the recipe source of truth
- 10 MCP tools (§7)
- Household profile: rules, dislikes, staples, defaults
- Meal plan (dinners by default; other meals allowed)
- Cook log with optional rating/notes; history queries
- Naive ingredient aggregation for a date range (§8)
- Static per-user bearer tokens (§9)
- Web: week view + recipe view (with `?servings=` scaling), server-rendered, no build step
- Deploy to one small host with TLS and continuous backups
- Migrate existing Google Docs recipes
- Update the `meal-planner` skill to use the tools

### Out of scope (later phases)
- Shopping list storage, check-off UI, live sync, offline/PWA (Phase 1)
- Unit conversion and smart merging (Phase 1)
- OAuth, multi-household signup, public catalog (Phase 2)
- MCP Apps in-chat UI (Phase 3)
- Images, nutrition, pantry inventory

## 3. User stories

| # | As the… | I want to… | So that… |
|---|---|---|---|
| U1 | Planner (via agent) | ask "plan 5 dinners for next week" | the agent uses our saved recipes, rules, and recent history |
| U2 | Planner | have the agent avoid repeats from the last ~3 weeks | we get variety without remembering ourselves |
| U3 | Planner | save a new recipe the agent found or invented | it's structured and reusable, not lost in chat |
| U4 | Planner | get one aggregated ingredient list for the week | the agent can push it to Todoist in one step |
| U5 | Cook | open tonight's recipe on my phone, scaled | I don't scroll past ads or prose |
| U6 | Planner | log "we made X, 4/5, needed more garlic" | ratings and notes inform future plans |
| U7 | Planner | have household rules (e.g. no celery) applied automatically | I stop repeating them |
| U8 | Owner | export everything as `.cook` files | I own my data |

## 4. Architecture

```mermaid
flowchart TB
  Agent[Claude / Claude Code / any MCP client] -- "Bearer token or capability URL" --> MCP
  Phone[Phone browser] -- "cookie (from token login)" --> Web

  subgraph bin["cookfile (one binary)"]
    MCP["/mcp — rmcp Streamable HTTP"]
    Web["/ , /r/:slug — maud templates"]
    CLI["cookfile CLI: serve, user, import, export, migrate"]
    Core["core: cooklang glue, scaling,<br/>ingredient normalization, aggregation, rules"]
    Store["store: sqlx + SQLite + FTS5"]
  end

  MCP --> Core
  Web --> Core
  CLI --> Core
  Core --> Store
  Store --> DB[(cookfile.db)]
  DB -. Litestream .-> Bucket[(S3-compatible bucket)]
```

### Key decisions
| Decision | Choice | Rationale |
|---|---|---|
| Recipe source of truth | Cooklang text in `recipe.source_text` | Plain text, diffable, exportable; derived tables rebuilt on save |
| Derived data | `recipe_ingredient`, `recipe_tag`, `recipe_fts` | Rebuilt in the same transaction as every save; never edited directly |
| Tenancy | `household_id` on every row from day one | Makes Phase 2 multi-tenant a non-migration |
| IDs | ULIDs for rows; human slugs for recipes | Slugs are agent- and URL-friendly; ULIDs sort by time |
| Time | Household time zone stored; dates as `YYYY-MM-DD` | "Today" and "this week" are household-local |
| Crate layout | Single binary crate with modules | Split into a workspace only when Phase 2 needs it |

## 5. Recipe format (Cooklang conventions)

Recipes are Cooklang with a YAML front-matter metadata block. Cookfile reads these metadata keys:

| Key | Type | Required | Notes |
|---|---|---|---|
| `title` | string | yes | Display name; slug derived from it if none given |
| `servings` | integer | yes | Base for scaling |
| `time` | string or minutes | recommended | e.g. `40 minutes`, `1h 15m` → `total_minutes` |
| `tags` | list | recommended | lowercase, kebab-case |
| `source` | URL or `generated` / `original` | optional | Maps to `origin` + `source_url` |
| `tested` | bool | optional | Defaults false; set true via `log_cooked(mark_tested)` |
| `description` | string | optional | One line, no life stories |

Example:

```cooklang
---
title: Sheet Pan Chicken Fajitas
servings: 4
time: 40 minutes
tags: [chicken, sheet-pan, weeknight, mexican]
source: generated
description: Weeknight fajitas with one pan to wash.
---

Heat the oven to 425°F.

Slice @chicken breast{1.5%lb} into strips. Slice @bell pepper{3} and @yellow onion{1}.

Toss everything with @olive oil{2%tbsp}, @chili powder{2%tsp}, @ground cumin{1%tsp}, and @kosher salt{1%tsp} on a #sheet pan{}.

Roast for ~{20%minutes}, until the chicken reaches 165°F.

Serve in warm @flour tortilla{8} with @lime{1} wedges.
```

### Parsing rules
- Parse with the `cooklang` crate. Pin the version; enable only extensions we document. Phase 0 uses the parser's canonical mode (no extensions): front matter, sections (`== Name ==`), notes (`> text`), and fixed amounts (`{=1%tsp}`).
- Parse errors → tool error with line/column and the parser's message (§7.0).
- Ingredient names are matched to canonical ingredients via `ingredient_alias` (lowercased, trimmed, simple singularization). Unmatched names are kept with `ingredient_id = NULL` and reported as warnings.
- Quantities that are non-numeric (`some`, `to taste`) or ranges (`2-3`) keep `quantity = NULL` and `quantity_text` set; they are never scaled.
- Each mention of an ingredient is its own `recipe_ingredient` row. `get_recipe` merges repeat mentions for display: same name and unit add up, and a bare mention (`@salt{}`) folds into one with an amount.
- A unit containing `@ # ~ { }` means a missing `}`; that's a parse error, not a unit.

## 6. Data model

SQLite, `PRAGMA foreign_keys = ON`, WAL mode. Timestamps are RFC 3339 UTC text. Dates are household-local `YYYY-MM-DD`.

```sql
-- 0001_init.sql

CREATE TABLE household (
  id               TEXT PRIMARY KEY,               -- ULID
  name             TEXT NOT NULL,
  time_zone        TEXT NOT NULL DEFAULT 'America/New_York',
  week_start       TEXT NOT NULL DEFAULT 'monday'
                   CHECK (week_start IN ('monday','sunday')),
  default_servings INTEGER NOT NULL DEFAULT 2 CHECK (default_servings > 0),
  planned_meals    TEXT NOT NULL DEFAULT '["dinner"]', -- JSON array
  created_at       TEXT NOT NULL
);

CREATE TABLE member (
  id            TEXT PRIMARY KEY,                  -- ULID
  household_id  TEXT NOT NULL REFERENCES household(id) ON DELETE CASCADE,
  name          TEXT NOT NULL,
  token_hash    TEXT NOT NULL UNIQUE,              -- SHA-256 hex of a 32-byte random token
  created_at    TEXT NOT NULL,
  revoked_at    TEXT
);

-- Household rules the agent must respect
CREATE TABLE household_rule (
  id            INTEGER PRIMARY KEY,
  household_id  TEXT NOT NULL REFERENCES household(id) ON DELETE CASCADE,
  kind          TEXT NOT NULL CHECK (kind IN
                  ('avoid_ingredient',   -- value = canonical ingredient name
                   'avoid_combination',  -- value = JSON array of ingredient names
                   'prefer',             -- free text, e.g. "quick weeknight meals"
                   'note')),             -- free text, anything else
  value         TEXT NOT NULL,
  note          TEXT,
  created_at    TEXT NOT NULL
);

-- Canonical ingredients (global in Phase 0; seeded from seed/ingredients.toml)
CREATE TABLE ingredient (
  id     INTEGER PRIMARY KEY,
  name   TEXT NOT NULL UNIQUE,                     -- e.g. "bell pepper"
  aisle  TEXT                                      -- e.g. "produce"
);

CREATE TABLE ingredient_alias (
  alias          TEXT PRIMARY KEY,                 -- normalized, e.g. "red bell pepper"
  ingredient_id  INTEGER NOT NULL REFERENCES ingredient(id) ON DELETE CASCADE
);

CREATE TABLE staple (
  household_id   TEXT NOT NULL REFERENCES household(id) ON DELETE CASCADE,
  ingredient_id  INTEGER NOT NULL REFERENCES ingredient(id),
  PRIMARY KEY (household_id, ingredient_id)
);

CREATE TABLE recipe (
  id             TEXT PRIMARY KEY,                 -- ULID
  household_id   TEXT REFERENCES household(id) ON DELETE CASCADE, -- NULL reserved for Phase 2 public catalog
  slug           TEXT NOT NULL,
  title          TEXT NOT NULL,
  description    TEXT,
  source_text    TEXT NOT NULL,                    -- Cooklang, source of truth
  servings       INTEGER NOT NULL CHECK (servings > 0),
  total_minutes  INTEGER,
  origin         TEXT NOT NULL DEFAULT 'original'
                 CHECK (origin IN ('original','generated','imported')),
  source_url     TEXT,
  tested         INTEGER NOT NULL DEFAULT 0,
  created_at     TEXT NOT NULL,
  updated_at     TEXT NOT NULL,
  archived_at    TEXT,
  UNIQUE (household_id, slug)
);

-- Derived on every save
CREATE TABLE recipe_ingredient (
  recipe_id      TEXT NOT NULL REFERENCES recipe(id) ON DELETE CASCADE,
  position       INTEGER NOT NULL,
  raw_name       TEXT NOT NULL,
  ingredient_id  INTEGER REFERENCES ingredient(id),
  quantity       REAL,                             -- NULL if non-numeric
  quantity_text  TEXT,                             -- original text, always set if present
  unit           TEXT,                             -- normalized unit token, e.g. "tbsp", "lb"
  note           TEXT,
  fixed          INTEGER NOT NULL DEFAULT 0,       -- 1 for {=...} amounts, never scaled (0002)
  normalized_name TEXT NOT NULL DEFAULT '',        -- normalized raw_name, for matching (0002)
  PRIMARY KEY (recipe_id, position)
);

CREATE TABLE recipe_tag (
  recipe_id  TEXT NOT NULL REFERENCES recipe(id) ON DELETE CASCADE,
  tag        TEXT NOT NULL,
  PRIMARY KEY (recipe_id, tag)
);

CREATE VIRTUAL TABLE recipe_fts USING fts5(
  recipe_id UNINDEXED, title, description, ingredients, tags, body,
  tokenize = 'porter unicode61'
);

CREATE TABLE plan_entry (
  id             TEXT PRIMARY KEY,                 -- ULID
  household_id   TEXT NOT NULL REFERENCES household(id) ON DELETE CASCADE,
  date           TEXT NOT NULL,                    -- YYYY-MM-DD, household-local
  meal           TEXT NOT NULL DEFAULT 'dinner',
  recipe_id      TEXT REFERENCES recipe(id) ON DELETE SET NULL,
  note           TEXT,                             -- e.g. "leftovers", "eat out"
  servings       INTEGER,                          -- NULL = recipe default
  created_at     TEXT NOT NULL,
  UNIQUE (household_id, date, meal),
  CHECK (recipe_id IS NOT NULL OR note IS NOT NULL)
);

CREATE TABLE cook_log (
  id             TEXT PRIMARY KEY,                 -- ULID
  household_id   TEXT NOT NULL REFERENCES household(id) ON DELETE CASCADE,
  recipe_id      TEXT NOT NULL REFERENCES recipe(id) ON DELETE CASCADE,
  member_id      TEXT REFERENCES member(id) ON DELETE SET NULL,
  cooked_on      TEXT NOT NULL,                    -- YYYY-MM-DD
  rating         INTEGER CHECK (rating BETWEEN 1 AND 5),
  notes          TEXT,
  created_at     TEXT NOT NULL
);

CREATE INDEX idx_plan_household_date ON plan_entry (household_id, date);
CREATE INDEX idx_cook_household_date ON cook_log (household_id, cooked_on);
CREATE INDEX idx_cook_recipe ON cook_log (recipe_id, cooked_on);
CREATE INDEX idx_ri_ingredient ON recipe_ingredient (ingredient_id);
```

### Derived view used by several tools

```sql
CREATE VIEW recipe_stats AS
SELECT r.id AS recipe_id,
       COUNT(c.id)          AS times_cooked,
       MAX(c.cooked_on)     AS last_cooked,
       ROUND(AVG(c.rating), 1) AS avg_rating
FROM recipe r LEFT JOIN cook_log c ON c.recipe_id = r.id
GROUP BY r.id;
```

### Save transaction (`core::recipes::save`)
1. Parse Cooklang → `ParsedRecipe` (fail fast with error).
2. Validate metadata (`title`, `servings` required).
3. Derive slug (`title` → kebab-case, dedupe with `-2`, `-3`) unless updating.
4. Upsert `recipe`.
5. Delete + reinsert `recipe_ingredient`, `recipe_tag`, `recipe_fts` rows.
6. Compute warnings: unmatched ingredients, rule conflicts, missing `time`/`tags`.
7. Commit. Return slug + summary + warnings.

## 7. MCP tools

### 7.0 Conventions (all tools)
- **Transport:** Streamable HTTP at `/mcp` (and `/mcp/t/{token}`, §9).
- **Results:** every tool returns
  - `content`: a short, readable text summary for the model (markdown-ish, compact), and
  - `structuredContent`: JSON matching the tool's declared `outputSchema`.
- **Errors the model can fix** (bad slug, parse error, invalid date) return a tool result with `isError: true` and a message that says *how to fix it*. Protocol errors are reserved for real server faults.
- **Rules are flagged, not hidden.** Recipes that conflict with household rules still appear, with a `conflicts` array. The agent decides.
- **Dates** accept `YYYY-MM-DD` or the literals `today`, `yesterday`, `tomorrow` for a single day, and `this_week`, `next_week`, `last_week` for the start of a range, where noted. All resolved in the household time zone; weeks start on the household's `week_start`.
- **Limits:** list results default to 10, max 25.
- **Descriptions matter.** Tool descriptions below are the actual strings the model sees; keep them short, imperative, and specific about when to use the tool.

### Tool index

| # | Tool | Read/Write |
|---|---|---|
| 1 | `get_household` | R |
| 2 | `update_household` | W |
| 3 | `search_recipes` | R |
| 4 | `get_recipe` | R |
| 5 | `save_recipe` | W |
| 6 | `get_plan` | R |
| 7 | `set_plan` | W |
| 8 | `get_plan_ingredients` | R |
| 9 | `log_cooked` | W |
| 10 | `get_history` | R |

---

### 7.1 `get_household`
**Description:** "Get the household profile: members, default servings, planned meals, week start, rules (foods to avoid, preferences), and pantry staples. Call this first when planning meals."

**Input:** `{}`

**Output:**
```json
{
  "name": "Example household",
  "time_zone": "America/New_York",
  "week_start": "monday",
  "default_servings": 2,
  "planned_meals": ["dinner"],
  "members": [{"name": "Alex"}, {"name": "Sam"}],
  "rules": [
    {"id": 1, "kind": "avoid_ingredient", "value": "celery"},
    {"id": 2, "kind": "prefer", "value": "simple weeknight meals, ≤ 45 min"}
  ],
  "staples": ["kosher salt", "black pepper", "olive oil", "garlic"]
}
```

### 7.2 `update_household`
**Description:** "Change household settings, rules, or staples. Use when the user states a lasting preference (e.g. 'we don't eat celery', 'we always have rice')."

**Input:**
```json
{
  "default_servings": 2,
  "planned_meals": ["dinner"],
  "add_rules": [{"kind": "avoid_ingredient", "value": "celery", "note": "strong dislike"}],
  "remove_rule_ids": [3],
  "add_staples": ["rice"],
  "remove_staples": ["garlic"]
}
```
All fields optional; `week_start` (`monday`/`sunday`) and `time_zone` (IANA) can be changed too. All-or-nothing: any invalid field → `isError`, nothing written.
- Staple names are resolved to canonical ingredients; unknown names → `isError` listing close matches (shared words or similar spelling).
- Rule `value` is text, except `avoid_combination`, which takes a list of two or more ingredients. Adding a rule that already exists (same kind and value) is a no-op. Unknown `remove_rule_ids` → `isError`.
- Limits: 50 rules, 100 staples, 6 planned meals.

**Output:** the full household profile (same as 7.1).

### 7.3 `search_recipes`
**Description:** "Search the household's saved recipes by text, tags, ingredients, cook time, and recency. Use before inventing new recipes. Results show when each was last cooked, its rating, and any conflicts with household rules."

**Input:**
```json
{
  "query": "chicken sheet pan",
  "tags": ["weeknight"],
  "includes_ingredients": ["chicken breast"],
  "excludes_ingredients": ["mushroom"],
  "max_minutes": 45,
  "not_cooked_in_days": 21,
  "tested_only": false,
  "sort": "relevance",
  "limit": 10
}
```
`sort` ∈ `relevance` (default when `query` set), `least_recent`, `top_rated`, `newest`.

**Output:**
```json
{
  "results": [
    {
      "slug": "sheet-pan-chicken-fajitas",
      "title": "Sheet Pan Chicken Fajitas",
      "total_minutes": 40,
      "servings": 4,
      "tags": ["chicken","sheet-pan","weeknight","mexican"],
      "tested": true,
      "times_cooked": 3,
      "last_cooked": "2026-11-18",
      "avg_rating": 4.3,
      "conflicts": []
    }
  ],
  "total_matches": 1
}
```

**Implementation:** FTS5 `MATCH` for `query` (bm25 ranking), joined with `recipe_stats`; filters applied in SQL; `conflicts` computed in Rust from `recipe_ingredient` × `household_rule`.

### 7.4 `get_recipe`
**Description:** "Get one recipe with structured ingredients and steps, optionally scaled to a number of servings. Set include_source to get the raw Cooklang text for editing."

**Input:** `{ "slug": "sheet-pan-chicken-fajitas", "servings": 2, "include_source": false }`

**Output:**
```json
{
  "slug": "sheet-pan-chicken-fajitas",
  "title": "Sheet Pan Chicken Fajitas",
  "description": "Weeknight fajitas with one pan to wash.",
  "servings": 2,
  "base_servings": 4,
  "total_minutes": 40,
  "tags": ["chicken","sheet-pan","weeknight","mexican"],
  "origin": "generated",
  "source_url": null,
  "tested": true,
  "ingredients": [
    {"name": "chicken breast", "quantity": 0.75, "unit": "lb", "canonical": "chicken breast", "aisle": "meat"},
    {"name": "kosher salt", "quantity": 0.5, "unit": "tsp", "canonical": "kosher salt", "aisle": "spices", "staple": true}
  ],
  "cookware": ["sheet pan"],
  "steps": [
    {"n": 1, "text": "Heat the oven to 425°F.", "timers": []},
    {"n": 4, "text": "Roast for 20 minutes, until the chicken reaches 165°F.", "timers": [{"quantity": 20, "unit": "minutes"}]}
  ],
  "stats": {"times_cooked": 3, "last_cooked": "2026-11-18", "avg_rating": 4.3},
  "web_url": "https://cookfile.example.com/r/sheet-pan-chicken-fajitas?servings=2",
  "source_text": null
}
```

**Scaling:** linear by `servings / base_servings`; rounded to sensible precision per unit (e.g. tsp to ¼, counts to whole or ½). Non-numeric quantities unchanged. Fixed-quantity markers from the parser (if used) are not scaled.

### 7.5 `save_recipe`
**Description:** "Create or update a recipe from Cooklang text. Use Cooklang markup: @ingredient{qty%unit}, #cookware{}, ~{time%unit}, with YAML front matter for title, servings, time, tags, source. Write steps in your own words; for recipes from the web, keep the URL in `source`. Returns warnings to fix (unknown ingredients, rule conflicts)."

**Input:**
```json
{
  "cooklang": "---\ntitle: ...\n---\n...",
  "slug": null,
  "origin": "generated",
  "source_url": null
}
```
- `slug` null → create (slug derived). Slug set → update that recipe (error if not found).
- `origin`/`source_url` override front-matter `source` if given.

**Output:**
```json
{
  "slug": "sheet-pan-chicken-fajitas",
  "created": true,
  "ingredient_count": 10,
  "step_count": 5,
  "warnings": [
    {"code": "unmatched_ingredient", "message": "'flour tortilla' has no canonical match; closest: 'tortilla (flour)'. It will still appear in lists by its raw name."},
    {"code": "rule_conflict", "message": "Contains 'celery', which the household avoids."}
  ],
  "web_url": "https://cookfile.example.com/r/sheet-pan-chicken-fajitas"
}
```

**Errors (`isError: true`):** parse error (with line:col), missing `title`/`servings`, slug not found on update, Cooklang > 64 KB.

### 7.6 `get_plan`
**Description:** "Get the meal plan for a date range (default: this week). Shows each day's recipe or note."

**Input:** `{ "start": "this_week", "days": 7 }` — `start` accepts a day or `this_week` / `next_week` / `last_week` (resolved using `week_start`). `days` 1–14.

Each `recipe` also carries a `web_url` scaled to the planned servings. `unplanned_dates` lists days missing at least one of the household's planned meals.

**Output:**
```json
{
  "start": "2026-12-14",
  "end": "2026-12-20",
  "entries": [
    {"date": "2026-12-14", "weekday": "Mon", "meal": "dinner",
     "recipe": {"slug": "sheet-pan-chicken-fajitas", "title": "Sheet Pan Chicken Fajitas", "total_minutes": 40},
     "servings": 2, "note": null},
    {"date": "2026-12-15", "weekday": "Tue", "meal": "dinner", "recipe": null, "servings": null, "note": "leftovers"}
  ],
  "unplanned_dates": ["2026-12-19", "2026-12-20"]
}
```

### 7.7 `set_plan`
**Description:** "Set meals in the plan. Each entry is a date + meal with either a recipe slug or a note (e.g. 'leftovers', 'eat out'). Use mode 'replace_range' to clear the range first."

**Input:**
```json
{
  "entries": [
    {"date": "2026-12-14", "meal": "dinner", "recipe_slug": "sheet-pan-chicken-fajitas", "servings": 2},
    {"date": "2026-12-15", "meal": "dinner", "note": "leftovers"}
  ],
  "mode": "merge",
  "range": {"start": "2026-12-14", "end": "2026-12-20"}
}
```
- `mode` ∈ `merge` (default; upsert per date+meal) or `replace_range` (requires `range`; deletes entries in range first, in the same transaction). `range.end` defaults to six days after `range.start`; every entry must fall inside the range.
- An entry with `recipe_slug: null` and `note: null` deletes that slot.
- `date` accepts a day (`YYYY-MM-DD`, `today`, `tomorrow`). `meal` must be one of the household's `planned_meals`; it defaults to `dinner` (or the only planned meal). `servings` defaults to the household's `default_servings`.
- All-or-nothing: any invalid slug/date/meal → `isError`, nothing written. At most 50 entries and 31 days per call.

**Output:** same shape as `get_plan` for the affected range (the `range`, or the span of the entries), plus `warnings`: `rule_conflict`, `recently_cooked` (within the last 14 days), `repeat_in_plan` (same recipe twice in the affected days), `past_date`.

### 7.8 `get_plan_ingredients`
**Description:** "Get the combined ingredient list for planned recipes in a date range, scaled to planned servings, grouped by aisle. Staples are excluded unless include_staples is true. Use this to build the shopping list."

**Input:** `{ "start": "next_week", "days": 7, "include_staples": false }` — `start` and `days` as in `get_plan` (default `this_week`, 1–14 days).

**Output:**
```json
{
  "range": {"start": "2026-12-14", "end": "2026-12-20"},
  "recipes": ["sheet-pan-chicken-fajitas", "lemon-orzo-salmon"],
  "aisles": [
    {"aisle": "produce", "items": [
      {"name": "bell pepper", "amounts": [{"quantity": 1.5, "unit": null}], "from": ["sheet-pan-chicken-fajitas"]},
      {"name": "lemon", "amounts": [{"quantity": 2, "unit": null}], "from": ["lemon-orzo-salmon"]}
    ]},
    {"aisle": "meat", "items": [
      {"name": "chicken breast", "amounts": [{"quantity": 0.75, "unit": "lb"}], "from": ["sheet-pan-chicken-fajitas"]}
    ]}
  ],
  "unmatched": [
    {"raw_name": "flour tortilla", "amounts": [{"quantity": 4, "unit": null}], "from": ["sheet-pan-chicken-fajitas"]}
  ],
  "excluded_staples": ["kosher salt", "olive oil"]
}
```
- `range` is inclusive; `recipes` lists each planned recipe once, in plan order. Note-only slots ("leftovers") add nothing.
- An `amount` that isn't a number (`some`, a range like `2-3`) has `quantity: null` and a `quantity_text`, listed as written. An ingredient the recipes mention without an amount has `amounts: []`.
- `excluded_staples` names only the staples these recipes use. With `include_staples`, staples are listed with `"staple": true` instead.
- `unmatched` items keep the name as written (lowercased); add them to the list as-is.

See §8 for the aggregation algorithm.

### 7.9 `log_cooked`
**Description:** "Record that a recipe was cooked, with an optional 1–5 rating and notes. Set mark_tested when the household has actually cooked it and it worked."

**Input:** `{ "recipe_slug": "...", "date": "today", "rating": 4, "notes": "more garlic next time", "mark_tested": true }`

**Output:** `{ "logged": true, "updated_existing": false, "recipe_slug": "...", "date": "2026-12-12", "stats": {"times_cooked": 4, "last_cooked": "2026-12-12", "avg_rating": 4.3}, "tested": true }`

`date` accepts `YYYY-MM-DD`, `today` (default), or `yesterday`; future dates → `isError`. Logging the same recipe on the same date again updates that entry's rating and notes instead of counting it twice (`updated_existing: true`), so retries are safe.

### 7.10 `get_history`
**Description:** "Get what the household cooked recently, or the full history of one recipe. Use for variety ('avoid repeats') and favorites."

**Input:** `{ "days": 28, "recipe_slug": null, "limit": 25 }` — `days` 1–365 (ignored with `recipe_slug`, which returns that recipe's whole history with `since: null`); `limit` 1–25. Entries also carry `logged_by` (member name); `total_entries` counts entries before `limit`, and the summary covers all of them.

**Output:**
```json
{
  "since": "2026-11-14",
  "entries": [
    {"date": "2026-12-10", "recipe_slug": "lemon-orzo-salmon", "title": "Lemon Orzo Salmon", "rating": 5, "notes": null}
  ],
  "summary": {
    "most_cooked": [{"slug": "sheet-pan-chicken-fajitas", "count": 2}],
    "top_rated": [{"slug": "lemon-orzo-salmon", "avg_rating": 5.0}]
  }
}
```

> **Note on planned vs. cooked:** Phase 0 does not auto-log planned meals as cooked. The skill asks at the start of each planning session "did you make last week's meals?" and calls `log_cooked` for confirmed ones. Revisit after dogfooding.

### Candidate tool (deferred unless needed)
- `link_ingredient(raw_name, canonical)` — let the agent fix unmatched ingredients. In Phase 0 this is CLI-only (`cookfile ingredient alias ...`). Promote to a tool if unmatched warnings become annoying.

## 8. Naive aggregation (Phase 0)

Phase 0 deliberately avoids unit conversion. Algorithm for `get_plan_ingredients`:

1. Load plan entries in range with a recipe.
2. For each, load `recipe_ingredient` rows and scale by `effective_servings / recipe.servings`, where `effective_servings = entry.servings ?? household.default_servings`. Within one recipe, amounts of the same ingredient and unit add up before scaling, then round as `get_recipe` does (§7.4), so each recipe contributes what its scaled page shows. Fixed amounts (`=`) never scale.
3. Group key:
   - Matched: `(ingredient_id, unit)` where `unit` is the normalized unit token (`tbsp`, `tsp`, `cup`, `lb`, `oz`, `g`, `kg`, `ml`, `l`, `clove`, or `NULL` for counts).
   - Unmatched: `(normalized_name, unit)` (lowercase, accents folded, singular) → goes to `unmatched`.
4. Sum numeric quantities within a group. Non-numeric quantities (text and ranges) are kept as separate `amounts` entries with `quantity_text`, unscaled, each distinct text once.
5. Multiple groups for the same ingredient with different units are listed as multiple `amounts` on one item (e.g. `[{2, "tbsp"}, {0.5, "cup"}]`). **Phase 1 converts these.**
6. Drop staples unless `include_staples`.
7. Group items by `ingredient.aisle` (`NULL` → `"other"`); stable aisle order from config (`produce, meat, seafood, dairy, bakery, pantry, spices, frozen, other`).

### Unit normalization table (Phase 0)
Map common spellings to tokens: `tablespoon(s)/tbsp/T` → `tbsp`; `teaspoon(s)/tsp/t` → `tsp`; `cup(s)/c` → `cup`; `pound(s)/lb(s)` → `lb`; `ounce(s)/oz` → `oz`; `gram(s)/g` → `g`; `clove(s)` → `clove`; `can(s)` → `can`. Unknown units pass through lowercased.

### Ingredient seed
`seed/ingredients.toml` with ~300 common ingredients, their aisle, and aliases. Generate the first draft with an LLM, review by hand, commit. Compiled into the binary and applied by `cookfile migrate` and on `cookfile serve` startup. Applying it is idempotent: it adds missing ingredients and aliases and updates aisles, but never removes or changes an existing alias, so local fixes survive.

```toml
[[ingredient]]
name = "bell pepper"
aisle = "produce"
aliases = ["bell peppers", "red bell pepper", "green bell pepper", "sweet pepper"]
```

## 9. Auth (Phase 0)

- `cookfile user add --household <id> --name Alex` → prints a 32-byte random token **once** (base64url, prefix `ckf_`). Store `sha256(token)` in `member.token_hash`.
- Accepted on MCP and web:
  1. `Authorization: Bearer ckf_...` (Claude Code, MCP Inspector, scripts)
  2. **Capability URL** `/mcp/t/{token}` for MCP clients whose UI only accepts a URL. ⚠️ Verify the current Claude custom-connector auth options at build time; if a static header is supported, prefer it.
- Web login: `GET /login?token=...` → sets `HttpOnly; Secure; SameSite=Lax` cookie containing the token hash lookup key (session row not needed in Phase 0; cookie holds a signed member id with `cookie` crate + server secret). Redirects to `/` and strips the token from the URL.
- Tokens are looked up by their SHA-256 hash, so lookup timing reveals nothing useful (a hash prefix doesn't help forge a token). Tokens are never logged: request logs record the path only (no query string) with `/mcp/t/{token}` redacted.
- `cookfile user revoke <member>` sets `revoked_at`.
- HTTPS only (reverse proxy or platform TLS). Basic per-token rate limit: 60 req/min (`tower_governor` or a simple in-memory bucket).

## 10. Web (Phase 0)

Server-rendered, no JS required, < 15 KB per page including CSS.

| Route | Content |
|---|---|
| `GET /` | This week's plan (Mon–Sun), each day linking to its recipe; prev/next week links |
| `GET /r/{slug}?servings=N` | Recipe: title, time, servings stepper (plain links: −/+), ingredients, numbered steps, timers shown inline |
| `GET /r/{slug}.cook` | Raw Cooklang text (`text/plain`) |
| `GET /login?token=` | See §9 |
| `GET /healthz` | `ok` + DB check, unauthenticated |

Styling: system font stack, max-width ~38rem, large line height, `prefers-color-scheme` dark mode, high-contrast checkbox-ready list styles (reused in Phase 1). Optional ~20-line script: Screen Wake Lock toggle on recipe pages.

## 11. CLI

```
cookfile serve [--config cookfile.toml]
cookfile migrate                                       # also applies the ingredient seed
cookfile household create --name "Example household" --tz America/New_York
cookfile user add --household <id> --name <name>
cookfile user revoke <member-id>
cookfile import <dir-of-.cook-files> --household <id>
cookfile export --household <id> --out ./export/     # one .cook per recipe + plan.json + history.json
cookfile ingredient alias <raw> <canonical>
cookfile ingredient unmatched --household <id>        # report raw names with no canonical match
```

## 12. Configuration

`cookfile.toml` (every key optional; each overridable by a `COOKFILE_<SECTION>_<KEY>` env var, e.g. `COOKFILE_SERVER_BIND`, `COOKFILE_DATABASE_PATH`). See `cookfile.example.toml`.

```toml
[server]
bind = "0.0.0.0:8080"
public_url = "https://cookfile.example.com"
# cookie_secret: set COOKFILE_SERVER_COOKIE_SECRET rather than writing it here

[database]
path = "/data/cookfile.db"

[limits]
requests_per_minute = 60
max_recipe_bytes = 65536
```

## 13. Code layout

```
cookfile/
├── LICENSE-APACHE
├── LICENSE-MIT
├── README.md
├── CONTRIBUTING.md
├── CODE_OF_CONDUCT.md
├── SECURITY.md
├── .github/                         # issue + PR templates, CI workflow (M1)
├── docs/
│   ├── PROJECT_OVERVIEW.md
│   └── PHASE_0_SPEC.md
├── Cargo.toml                       # license = "MIT OR Apache-2.0"
├── cookfile.example.toml
├── migrations/
│   └── 0001_init.sql
├── seed/
│   └── ingredients.toml
├── skills/
│   └── meal-planner/SKILL.md        # updated skill, versioned with the server
├── src/
│   ├── main.rs                      # clap CLI dispatch
│   ├── config.rs
│   ├── auth.rs                      # token hashing, extractors, cookie
│   ├── core/
│   │   ├── mod.rs
│   │   ├── cooklang.rs              # parse → ParsedRecipe, metadata mapping
│   │   ├── ingredients.rs           # normalization, alias lookup, units
│   │   ├── scaling.rs
│   │   ├── aggregate.rs             # §8
│   │   ├── rules.rs                 # conflict detection
│   │   └── dates.rs                 # tz-aware today/this_week/next_week
│   ├── store/
│   │   ├── mod.rs                   # pool, migrations
│   │   ├── recipes.rs
│   │   ├── plan.rs
│   │   ├── history.rs
│   │   └── household.rs
│   ├── mcp/
│   │   ├── mod.rs                   # rmcp server + router mounting
│   │   └── tools.rs                 # 10 tools, input/output structs (serde + schemars)
│   └── web/
│       ├── mod.rs                   # axum routes
│       ├── templates.rs             # maud
│       └── style.css                # include_str!
├── tests/
│   ├── fixtures/*.cook
│   ├── recipes_test.rs
│   ├── aggregate_test.rs
│   └── mcp_test.rs                  # spin server, call tools over HTTP
├── Dockerfile
├── fly.toml                         # or deploy/caddy + systemd
└── litestream.yml
```

### Crates (pin exact versions at implementation time)
`tokio`, `axum`, `tower-http`, `rmcp` (server + streamable HTTP features), `sqlx` (sqlite, migrate, macros), `cooklang`, `serde`, `serde_json`, `schemars`, `maud`, `clap`, `jiff` (tz-aware dates), `ulid`, `sha2`, `base64`, `rand`, `cookie`, `tracing`, `tracing-subscriber`, `thiserror`, `anyhow`, `toml`.

## 14. Deployment

- **Image:** multi-stage Dockerfile → `gcr.io/distroless/cc` (or `scratch` with musl) + `litestream` binary. Target image < 30 MB.
- **Host:** one small VM or Fly machine with a 1 GB volume at `/data`. TLS from the platform or Caddy.
- **Backups:** Litestream continuous replication to an S3-compatible bucket; test a restore before migrating real recipes (`litestream restore -o /tmp/test.db ...`).
- **Startup:** `litestream restore -if-db-not-exists` → `cookfile migrate` → `litestream replicate -exec "cookfile serve"`.
- **Expected cost:** ~$0–6/month.

## 15. Migration from Google Docs

1. Deploy, create household + two members, connect Claude to `/mcp`.
2. In one Claude session (with Google Docs connector): "Read each recipe in the meal-planning doc and save it to Cookfile with `save_recipe`, converting to Cooklang. Use origin `imported` if it came from a URL, else `original`. Report any warnings."
3. Review `cookfile ingredient unmatched`; add aliases or seed entries.
4. Seed household rules and staples via `update_household` (from the current skill's household section).
5. Optionally backfill history: "From the last few weeks of plans in the doc, log what we cooked."
6. Keep the Google Doc read-only for 2 weeks as a fallback, then archive.

## 16. Skill update (`skills/meal-planner/SKILL.md`)

Replace Google Docs steps with tool calls. New weekly flow:

1. `get_household` → rules, staples, servings.
2. Ask "Did you make last week's meals? Any ratings?" → `log_cooked` for each confirmed.
3. `get_history(days=21)` + `search_recipes(not_cooked_in_days=21, sort=top_rated)` for candidates.
4. Propose the week in chat (mix of favorites + 1–2 new). New recipes: web search or invent → show user → `save_recipe` on approval.
5. `set_plan` (mode `replace_range` for the target week).
6. `get_plan_ingredients` → push to Todoist (existing step), grouped by aisle sections; include `unmatched` items as-is.
7. Share `web_url` links for each night.

Remove the household-details section from the skill once it lives in `get_household` (skill should say "always read the household profile; never assume").

## 17. Testing

| Layer | What | How |
|---|---|---|
| Unit | Cooklang → ParsedRecipe mapping, metadata, units | Fixture `.cook` files, golden JSON snapshots (`insta`) |
| Unit | Scaling & rounding | Table tests (½ tsp × 1.5, counts, non-numeric) |
| Unit | Aggregation | Multi-recipe fixtures incl. mixed units, staples, unmatched |
| Unit | Rule conflicts, date resolution across tz/DST and week starts | Table tests |
| Integration | Store transactions (save rebuilds derived rows; set_plan all-or-nothing) | In-memory SQLite |
| Integration | MCP tools end-to-end | Start server on random port; call via `rmcp` client; assert `structuredContent` against `outputSchema` |
| Manual | Real agent behavior | MCP Inspector + Claude; a scripted "plan next week" session checklist |
| Ops | Backup/restore | Restore drill before migration |

CI: `cargo fmt --check`, `cargo clippy -D warnings`, `cargo test`, build Docker image.

## 18. Observability

- `tracing` JSON logs: request id, member id (not token), tool name, latency, `isError`.
- `get_plan_ingredients` also logs its item and unmatched counts, for the unmatched-ingredient rate (§20).
- Log every tool call's name + argument *keys* (not values) for debugging agent behavior.
- `cookfile stats` CLI: recipes, unmatched ingredient count, tool call counts (from a small `tool_call_log` table, optional, 30-day retention).

## 19. Milestones

- [x] **M0 — Open-source scaffold** (first commit): licenses, README, CONTRIBUTING, CODE_OF_CONDUCT, SECURITY, templates, docs.
- [x] **M1 — Skeleton** (½ weekend): Cargo project (`license = "MIT OR Apache-2.0"`), CI workflow, config, axum `/healthz`, sqlx migrations, CLI `household`/`user` commands, token auth extractor, Dockerfile.
- [x] **M2 — Recipes core** (1 weekend): Cooklang parse + metadata, ingredient seed + normalization, save transaction, FTS, scaling. Tools 3, 4, 5. Unit tests.
- [x] **M3 — Household, plan, history** (½ weekend): tools 1, 2, 6, 7, 9, 10. Rule conflicts. Date resolution.
- [x] **M4 — Aggregation** (¼ weekend): tool 8 + tests.
- [ ] **M5 — Web + deploy** (½ weekend): `/`, `/r/{slug}`, login, CSS; deploy with TLS + Litestream; restore drill.
- [ ] **M6 — Migrate + skill** (¼ weekend): import Google Docs recipes, set rules/staples, update skill, first real planning session.
- [ ] **M7 — Dogfood** (2 weeks): use it for real; keep a running notes file.

## 20. Exit criteria & evaluation

Phase 0 is done when:
1. All existing recipes are in Cookfile; Google Docs is no longer used for planning.
2. Two consecutive weeks planned end-to-end with the updated skill.
3. Backup restore verified.

Then answer honestly, in a short write-up:
- Was planning faster, slower, or the same? Better variety?
- How often did the agent actually use `get_history` / `not_cooked_in_days` unprompted?
- Unmatched-ingredient rate on `get_plan_ingredients` (target < 10% of items). This sizes Phase 1's merging work.
- Which tool descriptions caused the agent to misuse tools? Rewrite them.
- Did the cook use the web recipe view? What was missing?
- **Go / no-go for Phase 1.**

## 21. Open questions

1. Does the current Claude custom-connector flow accept a static bearer header, or only OAuth / no-auth? (Determines whether the capability URL is needed.)
2. Should planned meals auto-log as cooked unless marked skipped? (Start manual; revisit.)
3. Breakfast/lunch: support now via `planned_meals`, or dinners only?
4. Store `.cook` mirror on disk (git-friendly) from day one, or export-only? (Leaning export-only for Phase 0.)
5. Canonical ingredients global vs. per-household? (Global in Phase 0; per-household overrides may be needed in Phase 2.)
