//! Template variable extraction, `@include(slug)` DAG cycle-safe expansion,
//! and MiniJinja rendering engine.

use std::collections::{BTreeSet, HashMap, HashSet};
use std::sync::LazyLock;

use minijinja::Environment;
use regex::Regex;
use thiserror::Error;

#[derive(Debug, Error)]
pub enum TemplateError {
    #[error("Template syntax or render error: {0}")]
    Render(#[from] minijinja::Error),
    #[error("Circular @include detected: {0}")]
    CircularInclude(String),
    #[error("Included prompt not found: {0}")]
    MissingInclude(String),
}

static INCLUDE_RE: LazyLock<Regex> =
    LazyLock::new(|| Regex::new(r"@include\(([a-zA-Z0-9_\-/]+)\)").expect("valid @include regex"));

/// Extracts all undeclared variable names referenced in a MiniJinja template.
pub fn extract_variables(source: &str) -> Result<Vec<String>, TemplateError> {
    let mut env = Environment::new();
    env.add_template("prompt", source)?;
    let tmpl = env.get_template("prompt")?;
    let vars: BTreeSet<String> = tmpl.undeclared_variables(true).into_iter().collect();
    Ok(vars.into_iter().collect())
}

/// Expands `@include(slug)` directives recursively with cycle detection.
pub fn expand_includes(
    root_id: &str,
    source: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
) -> Result<String, TemplateError> {
    let mut stack = HashSet::new();
    stack.insert(root_id.to_string());
    expand_inner(source, resolver, &mut stack)
}

fn expand_inner(
    source: &str,
    resolver: &dyn Fn(&str) -> Option<String>,
    stack: &mut HashSet<String>,
) -> Result<String, TemplateError> {
    let mut out = String::with_capacity(source.len());
    let mut last_end = 0;

    for caps in INCLUDE_RE.captures_iter(source) {
        let m = caps.get(0).expect("full match");
        let slug = caps.get(1).expect("slug capture").as_str();
        out.push_str(&source[last_end..m.start()]);

        if !stack.insert(slug.to_string()) {
            return Err(TemplateError::CircularInclude(slug.to_string()));
        }
        let target_body =
            resolver(slug).ok_or_else(|| TemplateError::MissingInclude(slug.to_string()))?;
        let expanded = expand_inner(&target_body, resolver, stack)?;
        stack.remove(slug);

        out.push_str(&expanded);
        last_end = m.end();
    }
    out.push_str(&source[last_end..]);
    Ok(out)
}

/// Renders a template string with string key-value variables.
pub fn render_template(
    source: &str,
    values: &HashMap<String, String>,
) -> Result<String, TemplateError> {
    let mut env = Environment::new();
    env.add_template("prompt", source)?;
    let tmpl = env.get_template("prompt")?;
    Ok(tmpl.render(values)?)
}

/// Fast local token estimation heuristic (CJK ~1.5 chars/token, ASCII ~4 chars/token).
pub fn estimate_tokens_fast(text: &str) -> usize {
    let mut cjk = 0usize;
    let mut other = 0usize;
    for ch in text.chars() {
        if ('\u{4E00}'..='\u{9FFF}').contains(&ch) {
            cjk += 1;
        } else {
            other += 1;
        }
    }
    (cjk * 2).div_ceil(3) + other.div_ceil(4)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn extracts_variables_and_renders() {
        let src = "请用 {{ language }} 审查：\n{{ code }}";
        let vars = extract_variables(src).expect("extract ok");
        assert_eq!(vars, vec!["code", "language"]);

        let mut map = HashMap::new();
        map.insert("language".into(), "Rust".into());
        map.insert("code".into(), "fn main() {}".into());
        let rendered = render_template(src, &map).expect("render ok");
        assert!(rendered.contains("请用 Rust 审查"));
        assert!(rendered.contains("fn main() {}"));
    }

    #[test]
    fn detects_circular_include() {
        let lookup = |slug: &str| -> Option<String> {
            match slug {
                "a" => Some("A -> @include(b)".to_string()),
                "b" => Some("B -> @include(a)".to_string()),
                _ => None,
            }
        };
        let err = expand_includes("root", "@include(a)", &lookup).unwrap_err();
        assert!(matches!(err, TemplateError::CircularInclude(ref s) if s == "a"));
    }
}
