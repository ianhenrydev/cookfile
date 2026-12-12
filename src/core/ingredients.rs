//! Ingredient name and unit normalization, and matching to canonical ingredients.
//!
//! Matching only has to be *consistent*, not linguistically correct: seed names,
//! seed aliases, and recipe names all go through [`normalize_name`], so an
//! imperfect singular ("molasses" -> "molasse") still matches itself.

use std::collections::HashMap;

use serde::Deserialize;

/// Display order for aisles; unknown aisles sort last.
pub const AISLES: &[&str] = &[
    "produce", "meat", "seafood", "dairy", "bakery", "pantry", "spices", "frozen", "other",
];

/// The seed file, embedded so every binary carries the ingredients it was built with.
pub const SEED_TOML: &str = include_str!("../../seed/ingredients.toml");

/// Leading words dropped when a full name has no match ("fresh basil" -> "basil").
const DESCRIPTORS: &[&str] = &[
    "fresh",
    "large",
    "small",
    "medium",
    "extra large",
    "jumbo",
    "boneless",
    "skinless",
    "organic",
    "ripe",
    "chopped",
    "minced",
    "diced",
    "sliced",
    "finely",
    "roughly",
    "thinly",
    "freshly",
    "grated",
    "peeled",
];

/// Fold the accented Latin letters common in recipes to ASCII ("jalapeño" -> "jalapeno").
pub fn fold_accents(s: &str) -> String {
    let mut out = String::with_capacity(s.len());
    for c in s.chars() {
        match c {
            'à' | 'á' | 'â' | 'ã' | 'ä' | 'å' => out.push('a'),
            'À' | 'Á' | 'Â' | 'Ã' | 'Ä' | 'Å' => out.push('A'),
            'ç' => out.push('c'),
            'Ç' => out.push('C'),
            'è' | 'é' | 'ê' | 'ë' => out.push('e'),
            'È' | 'É' | 'Ê' | 'Ë' => out.push('E'),
            'ì' | 'í' | 'î' | 'ï' => out.push('i'),
            'Ì' | 'Í' | 'Î' | 'Ï' => out.push('I'),
            'ñ' => out.push('n'),
            'Ñ' => out.push('N'),
            'ò' | 'ó' | 'ô' | 'õ' | 'ö' | 'ø' => out.push('o'),
            'Ò' | 'Ó' | 'Ô' | 'Õ' | 'Ö' | 'Ø' => out.push('O'),
            'ù' | 'ú' | 'û' | 'ü' => out.push('u'),
            'Ù' | 'Ú' | 'Û' | 'Ü' => out.push('U'),
            'ý' | 'ÿ' => out.push('y'),
            'Ý' => out.push('Y'),
            'ß' => out.push_str("ss"),
            'æ' => out.push_str("ae"),
            'Æ' => out.push_str("AE"),
            'œ' => out.push_str("oe"),
            'Œ' => out.push_str("OE"),
            other => out.push(other),
        }
    }
    out
}

/// Normalize an ingredient name for matching.
///
/// Lowercase, accents folded, hyphens/underscores/slashes as spaces, other
/// punctuation removed (apostrophes, periods, commas), whitespace collapsed,
/// and the last word singularized.
pub fn normalize_name(name: &str) -> String {
    let folded = fold_accents(name).to_lowercase();
    let cleaned: String = folded
        .chars()
        .filter_map(|c| match c {
            '-' | '_' | '/' => Some(' '),
            c if c.is_alphanumeric() || c.is_whitespace() || c == '%' => Some(c),
            _ => None,
        })
        .collect();
    let mut words: Vec<&str> = cleaned.split_whitespace().collect();
    let last = words.pop().map(singularize);
    let mut out = words.join(" ");
    if let Some(last) = last {
        if !out.is_empty() {
            out.push(' ');
        }
        out.push_str(&last);
    }
    out
}

/// A deliberately simple English singular. See the module docs for why that's fine.
fn singularize(word: &str) -> String {
    if word.len() <= 3 || word.ends_with("ss") || word.ends_with("us") || word.ends_with("is") {
        return word.to_owned();
    }
    if let Some(stem) = word.strip_suffix("ies") {
        return format!("{stem}y");
    }
    if let Some(stem) = word.strip_suffix("oes") {
        return format!("{stem}o");
    }
    for suffix in ["ches", "shes", "xes", "zes"] {
        if word.ends_with(suffix) {
            return word[..word.len() - 2].to_owned();
        }
    }
    word.strip_suffix('s').unwrap_or(word).to_owned()
}

/// Drop known leading descriptor words. Returns `None` if nothing was dropped.
fn strip_descriptors(normalized: &str) -> Option<String> {
    let mut rest = normalized;
    let mut stripped = false;
    'outer: loop {
        for d in DESCRIPTORS {
            if let Some(after) = rest.strip_prefix(d).and_then(|r| r.strip_prefix(' ')) {
                rest = after;
                stripped = true;
                continue 'outer;
            }
        }
        break;
    }
    (stripped && !rest.is_empty()).then(|| rest.to_owned())
}

/// Normalize a unit to a short token (spec §8). Unknown units pass through lowercased.
pub fn normalize_unit(unit: &str) -> Option<String> {
    let unit = unit.trim();
    if unit.is_empty() {
        return None;
    }
    // Case matters for the classic abbreviations: T = tablespoon, t = teaspoon.
    match unit {
        "T" | "Tb" | "Tbs" | "TB" => return Some("tbsp".into()),
        "t" => return Some("tsp".into()),
        "C" => return Some("cup".into()),
        _ => {}
    }
    let lower = unit.to_lowercase();
    let key = lower.trim_end_matches('.').replace(". ", " ");
    let token = match key.as_str() {
        "tablespoon" | "tablespoons" | "tbsp" | "tbsps" | "tbs" | "tbl" | "tbls" | "tblsp"
        | "tb" => "tbsp",
        "teaspoon" | "teaspoons" | "tsp" | "tsps" | "ts" => "tsp",
        "cup" | "cups" | "c" => "cup",
        "pound" | "pounds" | "lb" | "lbs" => "lb",
        "ounce" | "ounces" | "oz" | "ozs" => "oz",
        "fl oz" | "fl. oz" | "floz" | "fluid ounce" | "fluid ounces" => "fl oz",
        "gram" | "grams" | "g" | "gr" | "gm" | "gms" => "g",
        "kilogram" | "kilograms" | "kg" | "kgs" | "kilo" | "kilos" => "kg",
        "milliliter" | "milliliters" | "millilitre" | "millilitres" | "ml" | "mls" => "ml",
        "liter" | "liters" | "litre" | "litres" | "l" => "l",
        "quart" | "quarts" | "qt" | "qts" => "qt",
        "pint" | "pints" | "pt" | "pts" => "pt",
        "gallon" | "gallons" | "gal" => "gal",
        "clove" | "cloves" => "clove",
        "can" | "cans" | "tin" | "tins" => "can",
        "slice" | "slices" => "slice",
        "piece" | "pieces" | "pc" | "pcs" => "piece",
        "bunch" | "bunches" => "bunch",
        "sprig" | "sprigs" => "sprig",
        "head" | "heads" => "head",
        "stalk" | "stalks" | "rib" | "ribs" => "stalk",
        "package" | "packages" | "pkg" | "pkgs" | "packet" | "packets" => "package",
        "jar" | "jars" => "jar",
        "bottle" | "bottles" => "bottle",
        "bag" | "bags" => "bag",
        "box" | "boxes" => "box",
        "pinch" | "pinches" => "pinch",
        "dash" | "dashes" => "dash",
        "handful" | "handfuls" => "handful",
        "inch" | "inches" | "in" => "inch",
        "stick" | "sticks" => "stick",
        _ => return Some(lower),
    };
    Some(token.to_owned())
}

/// How a unit is rounded after scaling.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UnitKind {
    /// No unit, or a countable unit (clove, can, slice...).
    Count,
    /// tsp, tbsp.
    Spoon,
    Cup,
    /// lb, kg, l, qt, gal.
    LargeMeasure,
    /// oz, fl oz, pt.
    Ounce,
    /// g, ml.
    Metric,
    Other,
}

pub fn unit_kind(unit: Option<&str>) -> UnitKind {
    match unit {
        None => UnitKind::Count,
        Some(
            "clove" | "can" | "slice" | "piece" | "bunch" | "sprig" | "head" | "stalk" | "package"
            | "jar" | "bottle" | "bag" | "box" | "pinch" | "dash" | "handful" | "stick",
        ) => UnitKind::Count,
        Some("tsp" | "tbsp") => UnitKind::Spoon,
        Some("cup") => UnitKind::Cup,
        Some("lb" | "kg" | "l" | "qt" | "gal") => UnitKind::LargeMeasure,
        Some("oz" | "fl oz" | "pt") => UnitKind::Ounce,
        Some("g" | "ml") => UnitKind::Metric,
        Some(_) => UnitKind::Other,
    }
}

/// A canonical ingredient.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Canonical {
    pub id: i64,
    pub name: String,
    pub aisle: Option<String>,
}

/// In-memory lookup from normalized alias to canonical ingredient.
#[derive(Debug, Clone, Default)]
pub struct IngredientIndex {
    by_alias: HashMap<String, Canonical>,
    all: Vec<Canonical>,
}

impl IngredientIndex {
    /// Build from canonical ingredients and `(normalized alias, ingredient id)` pairs.
    pub fn new(
        ingredients: Vec<Canonical>,
        aliases: impl IntoIterator<Item = (String, i64)>,
    ) -> Self {
        let by_id: HashMap<i64, &Canonical> = ingredients.iter().map(|c| (c.id, c)).collect();
        let mut by_alias = HashMap::new();
        for (alias, id) in aliases {
            if let Some(c) = by_id.get(&id) {
                by_alias.insert(alias, (*c).clone());
            }
        }
        for c in &ingredients {
            by_alias
                .entry(normalize_name(&c.name))
                .or_insert_with(|| c.clone());
        }
        Self {
            by_alias,
            all: ingredients,
        }
    }

    pub fn is_empty(&self) -> bool {
        self.all.is_empty()
    }

    /// Find the canonical ingredient for a raw recipe name.
    pub fn lookup(&self, raw_name: &str) -> Option<&Canonical> {
        let normalized = normalize_name(raw_name);
        self.lookup_normalized(&normalized)
    }

    /// Like [`Self::lookup`] for an already-normalized name.
    pub fn lookup_normalized(&self, normalized: &str) -> Option<&Canonical> {
        self.by_alias.get(normalized).or_else(|| {
            strip_descriptors(normalized).and_then(|stripped| self.by_alias.get(&stripped))
        })
    }

    /// The canonical name that best shares words with `raw_name`, for "did you mean" hints.
    /// At least half of the two names' combined words must be shared: "black tea" is not a
    /// near miss for "black bean".
    pub fn closest(&self, raw_name: &str) -> Option<&str> {
        let normalized = normalize_name(raw_name);
        let words: Vec<&str> = normalized.split(' ').collect();
        let mut best: Option<(f64, &str)> = None;
        for c in &self.all {
            let candidate = normalize_name(&c.name);
            let cwords: Vec<&str> = candidate.split(' ').collect();
            let shared = words.iter().filter(|w| cwords.contains(w)).count();
            if shared == 0 {
                continue;
            }
            let union = words.len() + cwords.len() - shared;
            #[allow(clippy::cast_precision_loss)]
            let score = shared as f64 / union as f64;
            if score < 0.5 {
                continue;
            }
            let better = match best {
                None => true,
                Some((s, name)) => score > s || (score == s && c.name.len() < name.len()),
            };
            if better {
                best = Some((score, &c.name));
            }
        }
        best.map(|(_, name)| name)
    }

    /// Up to `n` canonical names loosely resembling `raw_name` (a shared word, one name
    /// containing the other, or similar spelling), best first. For "unknown ingredient" errors.
    pub fn close_matches(&self, raw_name: &str, n: usize) -> Vec<&str> {
        let normalized = normalize_name(raw_name);
        if normalized.is_empty() {
            return Vec::new();
        }
        let words: Vec<&str> = normalized.split(' ').collect();
        let mut scored: Vec<(f64, &str)> = self
            .all
            .iter()
            .filter_map(|c| {
                let candidate = normalize_name(&c.name);
                let cwords: Vec<&str> = candidate.split(' ').collect();
                let shared = words.iter().filter(|w| cwords.contains(w)).count();
                #[allow(clippy::cast_precision_loss)]
                let mut score = shared as f64 / (words.len() + cwords.len() - shared) as f64;
                if candidate.contains(&normalized) || normalized.contains(&candidate) {
                    score += 0.5;
                }
                // Typos: "mozarella" ~ "mozzarella cheese".
                let spelling = bigram_similarity(&normalized, &candidate);
                if spelling >= 0.6 {
                    score = score.max(spelling);
                }
                (score > 0.0).then_some((score, c.name.as_str()))
            })
            .collect();
        scored.sort_by(|a, b| {
            b.0.partial_cmp(&a.0)
                .unwrap_or(std::cmp::Ordering::Equal)
                .then_with(|| a.1.len().cmp(&b.1.len()))
                .then_with(|| a.1.cmp(b.1))
        });
        scored.into_iter().take(n).map(|(_, name)| name).collect()
    }
}

/// Dice similarity of two strings' character bigrams, ignoring spaces: 0.0 to 1.0.
fn bigram_similarity(a: &str, b: &str) -> f64 {
    fn bigrams(s: &str) -> Vec<(char, char)> {
        let chars: Vec<char> = s.chars().filter(|c| !c.is_whitespace()).collect();
        chars.windows(2).map(|w| (w[0], w[1])).collect()
    }
    let (a, mut b) = (bigrams(a), bigrams(b));
    let total = a.len() + b.len();
    if total == 0 {
        return 0.0;
    }
    let mut shared = 0;
    for pair in &a {
        if let Some(i) = b.iter().position(|p| p == pair) {
            b.swap_remove(i);
            shared += 1;
        }
    }
    #[allow(clippy::cast_precision_loss)]
    let similarity = (2 * shared) as f64 / total as f64;
    similarity
}

/// Whether `needle`'s words appear as a contiguous run in `haystack` (both normalized).
///
/// Used for search filters and rules: "chicken" matches "chicken thigh",
/// "mushroom" matches "cremini mushroom".
pub fn contains_words(haystack: &str, needle: &str) -> bool {
    if needle.is_empty() {
        return false;
    }
    let hay: Vec<&str> = haystack.split(' ').collect();
    let need: Vec<&str> = needle.split(' ').collect();
    hay.windows(need.len()).any(|w| w == need.as_slice())
}

/// The names one recipe ingredient can be matched by.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IngredientNames {
    /// Normalized raw name.
    pub normalized: String,
    /// Normalized canonical name, if matched.
    pub canonical: Option<String>,
}

/// A user-supplied ingredient term (search filter or household rule).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Term {
    pub text: String,
    normalized: String,
    canonical: Option<String>,
}

impl Term {
    pub fn new(text: &str, index: &IngredientIndex) -> Self {
        let normalized = normalize_name(text);
        let canonical = index
            .lookup_normalized(&normalized)
            .map(|c| normalize_name(&c.name));
        Self {
            text: text.trim().to_owned(),
            normalized,
            canonical,
        }
    }

    /// True if the term names this ingredient: same canonical ingredient, or the
    /// term's words appear in its raw or canonical name ("chicken" ~ "chicken thigh").
    pub fn matches(&self, ingredient: &IngredientNames) -> bool {
        if self.normalized.is_empty() {
            return false;
        }
        if let (Some(a), Some(b)) = (&self.canonical, &ingredient.canonical)
            && a == b
        {
            return true;
        }
        contains_words(&ingredient.normalized, &self.normalized)
            || ingredient
                .canonical
                .as_deref()
                .is_some_and(|c| contains_words(c, &self.normalized))
    }
}

/// One entry of `seed/ingredients.toml`.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct SeedIngredient {
    pub name: String,
    pub aisle: String,
    #[serde(default)]
    pub aliases: Vec<String>,
}

#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Seed {
    #[serde(rename = "ingredient")]
    pub ingredients: Vec<SeedIngredient>,
}

impl Seed {
    /// Parse and validate the embedded seed.
    pub fn embedded() -> anyhow::Result<Self> {
        Self::parse(SEED_TOML)
    }

    /// Parse and validate seed TOML: known aisles, no name or alias claimed twice.
    pub fn parse(text: &str) -> anyhow::Result<Self> {
        let seed: Seed = toml::from_str(text)?;
        let mut owner: HashMap<String, &str> = HashMap::new();
        for ingredient in &seed.ingredients {
            if !AISLES.contains(&ingredient.aisle.as_str()) {
                anyhow::bail!(
                    "seed ingredient {:?} has unknown aisle {:?}",
                    ingredient.name,
                    ingredient.aisle
                );
            }
            let tidy = ingredient
                .name
                .split_whitespace()
                .collect::<Vec<_>>()
                .join(" ")
                .to_lowercase();
            if tidy != ingredient.name {
                anyhow::bail!(
                    "seed ingredient name {:?} should be lowercase with single spaces ({tidy:?})",
                    ingredient.name
                );
            }
            for name in std::iter::once(&ingredient.name).chain(&ingredient.aliases) {
                let key = normalize_name(name);
                if let Some(previous) = owner.insert(key.clone(), &ingredient.name)
                    && previous != ingredient.name
                {
                    anyhow::bail!(
                        "seed alias {name:?} (normalized {key:?}) is claimed by both {previous:?} and {:?}",
                        ingredient.name
                    );
                }
            }
        }
        Ok(seed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names_normalize_consistently() {
        let cases = [
            ("Tomatoes", "tomato"),
            ("Red Bell Peppers", "red bell pepper"),
            ("  extra-virgin   olive oil ", "extra virgin olive oil"),
            ("Jalapeños", "jalapeno"),
            ("bird's eye chilies", "birds eye chily"),
            ("radishes", "radish"),
            ("peaches", "peach"),
            ("berries", "berry"),
            ("asparagus", "asparagus"),
            ("hummus", "hummus"),
            ("swiss", "swiss"),
            ("peas", "pea"),
            ("egg", "egg"),
            ("2% milk", "2% milk"),
            ("half-and-half", "half and half"),
            ("Crème fraîche", "creme fraiche"),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize_name(input), expected, "{input}");
        }
    }

    #[test]
    fn units_normalize_per_spec() {
        let cases = [
            ("tablespoons", "tbsp"),
            ("Tbsp", "tbsp"),
            ("T", "tbsp"),
            ("t", "tsp"),
            ("teaspoon", "tsp"),
            ("cups", "cup"),
            ("c", "cup"),
            ("pounds", "lb"),
            ("lbs", "lb"),
            ("oz.", "oz"),
            ("grams", "g"),
            ("cloves", "clove"),
            ("cans", "can"),
            ("Fl. Oz.", "fl oz"),
            ("Handfuls", "handful"),
            ("Splashes", "splashes"),
        ];
        for (input, expected) in cases {
            assert_eq!(normalize_unit(input).as_deref(), Some(expected), "{input}");
        }
        assert_eq!(normalize_unit("  "), None);
    }

    fn index() -> IngredientIndex {
        let ingredients = vec![
            Canonical {
                id: 1,
                name: "basil".into(),
                aisle: Some("produce".into()),
            },
            Canonical {
                id: 2,
                name: "bell pepper".into(),
                aisle: Some("produce".into()),
            },
            Canonical {
                id: 3,
                name: "fresh mozzarella".into(),
                aisle: Some("dairy".into()),
            },
            Canonical {
                id: 4,
                name: "mozzarella cheese".into(),
                aisle: Some("dairy".into()),
            },
            Canonical {
                id: 5,
                name: "flour tortilla".into(),
                aisle: Some("bakery".into()),
            },
        ];
        let aliases = vec![
            (normalize_name("red bell pepper"), 2),
            (normalize_name("mozzarella"), 4),
        ];
        IngredientIndex::new(ingredients, aliases)
    }

    #[test]
    fn lookup_uses_aliases_plurals_and_descriptors() {
        let index = index();
        let name = |raw: &str| index.lookup(raw).map(|c| c.name.clone());
        assert_eq!(name("Red Bell Peppers").as_deref(), Some("bell pepper"));
        assert_eq!(name("fresh basil").as_deref(), Some("basil"));
        assert_eq!(name("large chopped basil").as_deref(), Some("basil"));
        // An explicit entry wins over descriptor stripping.
        assert_eq!(
            name("fresh mozzarella").as_deref(),
            Some("fresh mozzarella")
        );
        assert_eq!(name("shredded mozzarella"), None);
        assert_eq!(name("dragon fruit"), None);
    }

    #[test]
    fn closest_prefers_word_overlap() {
        let index = index();
        assert_eq!(index.closest("roasted bell peppers"), Some("bell pepper"));
        assert_eq!(index.closest("corn tortillas"), None);
        assert_eq!(index.closest("dragon fruit"), None);
    }

    #[test]
    fn close_matches_are_loose_and_ranked() {
        let index = index();
        assert_eq!(
            index.close_matches("mozzarella", 3),
            ["fresh mozzarella", "mozzarella cheese"]
        );
        assert_eq!(index.close_matches("corn tortillas", 3), ["flour tortilla"]);
        assert_eq!(index.close_matches("pepper", 1), ["bell pepper"]);
        assert!(index.close_matches("dragon fruit", 3).is_empty());
        assert!(index.close_matches("  ", 3).is_empty());
        assert_eq!(index.close_matches("mozarella", 1), ["fresh mozzarella"]);
        assert_eq!(index.close_matches("tortila", 1), ["flour tortilla"]);
    }

    #[test]
    fn contains_words_matches_whole_word_runs() {
        assert!(contains_words("chicken thigh", "chicken"));
        assert!(contains_words("cremini mushroom", "mushroom"));
        assert!(contains_words("bell pepper", "bell pepper"));
        assert!(!contains_words("chickpea", "chick"));
        assert!(!contains_words("bell pepper", ""));
    }

    #[test]
    fn embedded_seed_is_valid() {
        let seed = Seed::embedded().unwrap();
        assert!(seed.ingredients.len() >= 300, "{}", seed.ingredients.len());
        for aisle in AISLES {
            assert!(
                seed.ingredients.iter().any(|i| &i.aisle == aisle),
                "no seed ingredient in aisle {aisle}"
            );
        }
    }

    #[test]
    fn seed_rejects_duplicate_aliases() {
        let err = Seed::parse(
            r#"
            [[ingredient]]
            name = "lime"
            aisle = "produce"
            aliases = ["citrus"]
            [[ingredient]]
            name = "lemon"
            aisle = "produce"
            aliases = ["citrus"]
            "#,
        )
        .unwrap_err();
        assert!(err.to_string().contains("citrus"), "{err}");
    }
}
