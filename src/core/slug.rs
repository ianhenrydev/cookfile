//! URL- and agent-friendly recipe slugs.

use super::ingredients::fold_accents;

const MAX_LEN: usize = 80;

/// `"Crème Brûlée (Easy!)"` -> `"creme-brulee-easy"`. Never empty.
pub fn slugify(title: &str) -> String {
    let folded = fold_accents(title).to_lowercase();
    let mut slug = String::with_capacity(folded.len());
    for c in folded.chars() {
        if c.is_ascii_alphanumeric() {
            slug.push(c);
        } else if !slug.is_empty() && !slug.ends_with('-') {
            slug.push('-');
        }
    }
    while slug.ends_with('-') {
        slug.pop();
    }
    if slug.len() > MAX_LEN {
        let cut = slug[..MAX_LEN].rfind('-').unwrap_or(MAX_LEN);
        slug.truncate(cut);
    }
    if slug.is_empty() {
        "recipe".to_owned()
    } else {
        slug
    }
}

/// Whether `slug` has the shape [`slugify`] produces, for validating input.
pub fn is_valid(slug: &str) -> bool {
    !slug.is_empty()
        && slug.len() <= MAX_LEN + 8
        && !slug.starts_with('-')
        && !slug.ends_with('-')
        && !slug.contains("--")
        && slug
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-')
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn slugs() {
        assert_eq!(
            slugify("Sheet Pan Chicken Fajitas"),
            "sheet-pan-chicken-fajitas"
        );
        assert_eq!(slugify("Crème Brûlée (Easy!)"), "creme-brulee-easy");
        assert_eq!(slugify("  Mom's   Best -- Chili  "), "mom-s-best-chili");
        assert_eq!(slugify("日本"), "recipe");
        let long = slugify(&"word ".repeat(40));
        assert!(long.len() <= MAX_LEN && !long.ends_with('-'), "{long}");
    }

    #[test]
    fn validity() {
        assert!(is_valid("sheet-pan-chicken-fajitas-2"));
        assert!(!is_valid("Sheet-Pan"));
        assert!(!is_valid("a--b"));
        assert!(!is_valid("-a"));
        assert!(!is_valid(""));
        assert!(!is_valid("a/../b"));
    }
}
