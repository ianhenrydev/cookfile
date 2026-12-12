-- Per-occurrence facts needed for scaling and aggregation (spec §5, §8).

-- 1 when the quantity is fixed (`@salt{=1%tsp}`) and must never be scaled.
ALTER TABLE recipe_ingredient ADD COLUMN fixed INTEGER NOT NULL DEFAULT 0;

-- The raw name after normalization (lowercase, accents folded, last word
-- singularized). Groups unmatched ingredients across recipes.
ALTER TABLE recipe_ingredient ADD COLUMN normalized_name TEXT NOT NULL DEFAULT '';

CREATE INDEX idx_ri_normalized_name ON recipe_ingredient (normalized_name);
CREATE INDEX idx_recipe_household ON recipe (household_id, archived_at);
