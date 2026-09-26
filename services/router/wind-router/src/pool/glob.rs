//! Model allow-list matching for a credential's `allowed_models`.
//!
//! The pool filters candidates on this before it looks at any health state, so
//! it is a pure string question with no notion of keys, cooldowns or quota: it
//! lives beside the pool rather than inside it.

/// Model allow-list match. An empty list allows every model; entries support
/// `*` (any run) and `?` (one character).
pub fn model_allowed(patterns: &[String], model_id: &str) -> bool {
    if patterns.is_empty() {
        return true;
    }
    patterns.iter().any(|pattern| glob_match(pattern, model_id))
}

/// Iterative glob match with one backtrack point (the last `*`), so a pathological
/// pattern cannot blow the stack the way a recursive matcher would.
fn glob_match(pattern: &str, text: &str) -> bool {
    let pattern: Vec<char> = pattern.chars().collect();
    let text: Vec<char> = text.chars().collect();
    let (mut pi, mut ti) = (0usize, 0usize);
    let mut star: Option<usize> = None;
    let mut star_text = 0usize;
    while ti < text.len() {
        if pi < pattern.len() && (pattern[pi] == '?' || pattern[pi] == text[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < pattern.len() && pattern[pi] == '*' {
            star = Some(pi);
            star_text = ti;
            pi += 1;
        } else if let Some(star_index) = star {
            pi = star_index + 1;
            star_text += 1;
            ti = star_text;
        } else {
            return false;
        }
    }
    while pi < pattern.len() && pattern[pi] == '*' {
        pi += 1;
    }
    pi == pattern.len()
}
