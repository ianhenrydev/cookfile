-- Phase 0 schema. See docs/PHASE_0_SPEC.md §6.
--
-- Conventions:
--   * Row IDs are ULIDs (TEXT) unless noted.
--   * Timestamps are RFC 3339 UTC text, e.g. 2026-12-12T16:04:05Z.
--   * Dates are household-local YYYY-MM-DD.
--   * household_id is on every household-owned row from day one.
--   * foreign_keys and WAL are set per connection by the application.

CREATE TABLE household (
  id               TEXT PRIMARY KEY,
  name             TEXT NOT NULL,
  time_zone        TEXT NOT NULL DEFAULT 'America/New_York',
  week_start       TEXT NOT NULL DEFAULT 'monday'
                   CHECK (week_start IN ('monday','sunday')),
  default_servings INTEGER NOT NULL DEFAULT 2 CHECK (default_servings > 0),
  planned_meals    TEXT NOT NULL DEFAULT '["dinner"]', -- JSON array
  created_at       TEXT NOT NULL
);

CREATE TABLE member (
  id            TEXT PRIMARY KEY,
  household_id  TEXT NOT NULL REFERENCES household(id) ON DELETE CASCADE,
  name          TEXT NOT NULL,
  token_hash    TEXT NOT NULL UNIQUE,              -- SHA-256 hex of the full token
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
  id             TEXT PRIMARY KEY,
  household_id   TEXT REFERENCES household(id) ON DELETE CASCADE, -- NULL reserved for the Phase 2 public catalog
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

-- Derived on every save; never edited directly
CREATE TABLE recipe_ingredient (
  recipe_id      TEXT NOT NULL REFERENCES recipe(id) ON DELETE CASCADE,
  position       INTEGER NOT NULL,
  raw_name       TEXT NOT NULL,
  ingredient_id  INTEGER REFERENCES ingredient(id),
  quantity       REAL,                             -- NULL if non-numeric
  quantity_text  TEXT,                             -- original text, always set if present
  unit           TEXT,                             -- normalized unit token, e.g. "tbsp", "lb"
  note           TEXT,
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
  id             TEXT PRIMARY KEY,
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
  id             TEXT PRIMARY KEY,
  household_id   TEXT NOT NULL REFERENCES household(id) ON DELETE CASCADE,
  recipe_id      TEXT NOT NULL REFERENCES recipe(id) ON DELETE CASCADE,
  member_id      TEXT REFERENCES member(id) ON DELETE SET NULL,
  cooked_on      TEXT NOT NULL,                    -- YYYY-MM-DD
  rating         INTEGER CHECK (rating BETWEEN 1 AND 5),
  notes          TEXT,
  created_at     TEXT NOT NULL
);

CREATE INDEX idx_member_household ON member (household_id);
CREATE INDEX idx_plan_household_date ON plan_entry (household_id, date);
CREATE INDEX idx_cook_household_date ON cook_log (household_id, cooked_on);
CREATE INDEX idx_cook_recipe ON cook_log (recipe_id, cooked_on);
CREATE INDEX idx_ri_ingredient ON recipe_ingredient (ingredient_id);

-- Per-recipe cook stats, used by search, get_recipe, and history tools
CREATE VIEW recipe_stats AS
SELECT r.id                    AS recipe_id,
       COUNT(c.id)             AS times_cooked,
       MAX(c.cooked_on)        AS last_cooked,
       ROUND(AVG(c.rating), 1) AS avg_rating
FROM recipe r LEFT JOIN cook_log c ON c.recipe_id = r.id
GROUP BY r.id;
