//! Household rules and conflict detection (spec §7.0: rules are flagged, not hidden).

use serde::{Deserialize, Serialize};

use super::ingredients::{IngredientIndex, IngredientNames, Term};

/// A row of `household_rule`.
#[derive(Debug, Clone, PartialEq, Eq, sqlx::FromRow)]
pub struct Rule {
    pub id: i64,
    pub kind: String,
    pub value: String,
    pub note: Option<String>,
}

/// A recipe's conflict with one household rule.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, schemars::JsonSchema)]
pub struct Conflict {
    pub rule_id: i64,
    pub message: String,
}

/// Rules that can conflict with a recipe, with their terms resolved once.
#[derive(Debug, Clone)]
pub struct RuleSet {
    rules: Vec<(Rule, Vec<Term>)>,
}

impl RuleSet {
    /// Keep the ingredient rules (`avoid_ingredient`, `avoid_combination`); others are advisory text.
    pub fn new(rules: Vec<Rule>, index: &IngredientIndex) -> Self {
        let rules = rules
            .into_iter()
            .filter_map(|rule| {
                let terms: Vec<Term> = match rule.kind.as_str() {
                    "avoid_ingredient" => vec![Term::new(&rule.value, index)],
                    "avoid_combination" => serde_json::from_str::<Vec<String>>(&rule.value)
                        .ok()?
                        .iter()
                        .map(|t| Term::new(t, index))
                        .collect(),
                    _ => return None,
                };
                (!terms.is_empty()).then_some((rule, terms))
            })
            .collect();
        Self { rules }
    }

    pub fn is_empty(&self) -> bool {
        self.rules.is_empty()
    }

    /// Conflicts between these rules and a recipe's ingredients.
    pub fn conflicts(&self, ingredients: &[IngredientNames]) -> Vec<Conflict> {
        let mut out = Vec::new();
        for (rule, terms) in &self.rules {
            let all_present = terms
                .iter()
                .all(|term| ingredients.iter().any(|i| term.matches(i)));
            if !all_present {
                continue;
            }
            let names: Vec<String> = terms.iter().map(|t| format!("'{}'", t.text)).collect();
            let mut message = if terms.len() == 1 {
                format!("Contains {}, which the household avoids", names[0])
            } else {
                format!(
                    "Combines {}, which the household avoids together",
                    names.join(" and ")
                )
            };
            if let Some(note) = rule.note.as_deref().filter(|n| !n.trim().is_empty()) {
                message.push_str(&format!(" ({})", note.trim()));
            }
            message.push('.');
            out.push(Conflict {
                rule_id: rule.id,
                message,
            });
        }
        out
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::ingredients::{Canonical, normalize_name};

    fn names(raw: &str, canonical: Option<&str>) -> IngredientNames {
        IngredientNames {
            normalized: normalize_name(raw),
            canonical: canonical.map(normalize_name),
        }
    }

    fn rule(id: i64, kind: &str, value: &str, note: Option<&str>) -> Rule {
        Rule {
            id,
            kind: kind.into(),
            value: value.into(),
            note: note.map(Into::into),
        }
    }

    #[test]
    fn avoid_ingredient_matches_words_and_canonical_aliases() {
        let index = IngredientIndex::new(
            vec![Canonical {
                id: 1,
                name: "green onion".into(),
                aisle: None,
            }],
            vec![(normalize_name("scallion"), 1)],
        );
        let rules = RuleSet::new(
            vec![
                rule(1, "avoid_ingredient", "celery", Some("strong dislike")),
                rule(2, "avoid_ingredient", "scallions", None),
                rule(3, "prefer", "quick meals", None),
            ],
            &index,
        );
        let recipe = [
            names("celery stalks", None),
            names("green onions", Some("green onion")),
        ];
        let conflicts = rules.conflicts(&recipe);
        assert_eq!(conflicts.len(), 2);
        assert_eq!(
            conflicts[0].message,
            "Contains 'celery', which the household avoids (strong dislike)."
        );
        assert_eq!(conflicts[1].rule_id, 2);
        assert!(rules.conflicts(&[names("carrot", None)]).is_empty());
    }

    #[test]
    fn avoid_combination_needs_every_term() {
        let index = IngredientIndex::default();
        let rules = RuleSet::new(
            vec![rule(7, "avoid_combination", r#"["fish", "cheese"]"#, None)],
            &index,
        );
        assert!(rules.conflicts(&[names("fish sauce", None)]).is_empty());
        let both = rules.conflicts(&[names("white fish", None), names("goat cheese", None)]);
        assert_eq!(both.len(), 1);
        assert_eq!(
            both[0].message,
            "Combines 'fish' and 'cheese', which the household avoids together."
        );
    }

    #[test]
    fn malformed_combination_is_ignored() {
        let rules = RuleSet::new(
            vec![rule(1, "avoid_combination", "not json", None)],
            &IngredientIndex::default(),
        );
        assert!(rules.is_empty());
    }
}
