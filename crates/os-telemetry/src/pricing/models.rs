//! Built-in model prices and provider alias matching.

use super::{LONG_CONTEXT_THRESHOLD, ModelPricing};

/// Official public list prices in USD per 1M tokens.
///
/// Families requested by the CFO engine: Claude, Gemini, GPT, DeepSeek,
/// MiniMax and GLM.  Cache-write defaults to 1.25x input (the Anthropic cache
/// creation convention) unless a model-specific value follows.
pub fn builtin_models() -> Vec<(&'static str, ModelPricing)> {
    fn m(input: f64, output: f64, cache_read: f64) -> ModelPricing {
        ModelPricing::new(input, output, cache_read)
    }

    vec![
        // Gemini 4 family.
        ("gemini-4-neon", m(3.0, 15.0, 0.15)),
        ("gemini-4-argon", m(2.0, 10.0, 0.1)),
        ("gemini-4-carbon", m(2.0, 10.0, 0.1)),
        ("gemini-4-hydrogen", m(1.5, 7.5, 0.075)),
        // Gemini 3 family.
        ("gemini-3.8-flash", m(0.75, 3.75, 0.075)),
        ("gemini-3.7-flash", m(0.75, 3.75, 0.075)),
        ("gemini-3.6-flash", m(0.75, 3.75, 0.075)),
        ("gemini-3.5-flash-lite", m(0.3, 2.5, 0.03)),
        ("gemini-3.5-flash", m(1.5, 9.0, 0.15)),
        ("gemini-3.1-flash-lite", m(0.25, 1.5, 0.025)),
        (
            "gemini-3.1-pro",
            m(2.0, 12.0, 0.2).with_long_context(LONG_CONTEXT_THRESHOLD, 4.0, 18.0, 0.4),
        ),
        (
            "gemini-3-pro",
            m(2.0, 12.0, 0.2).with_long_context(LONG_CONTEXT_THRESHOLD, 4.0, 18.0, 0.4),
        ),
        ("gemini-3-flash", m(0.5, 3.0, 0.05)),
        (
            "gemini-2.5-pro",
            m(1.25, 10.0, 0.125).with_long_context(LONG_CONTEXT_THRESHOLD, 2.5, 15.0, 0.25),
        ),
        ("gemini-2.5-flash-lite", m(0.1, 0.4, 0.01)),
        ("gemini-2.5-flash", m(0.3, 2.5, 0.03)),
        ("gemini-2.0-flash-lite", m(0.075, 0.3, 0.0075)),
        ("gemini-2.0-flash", m(0.15, 0.6, 0.015)),
        // Claude family.
        ("claude-opus-5-5", m(4.0, 20.0, 0.2)),
        ("claude-opus-5", m(5.0, 25.0, 0.5)),
        ("claude-opus-4-8", m(5.0, 25.0, 0.5)),
        ("claude-opus-4-7", m(5.0, 25.0, 0.5)),
        ("claude-opus-4-6", m(5.0, 25.0, 0.5)),
        ("claude-opus-4-5", m(5.0, 25.0, 0.5)),
        ("claude-opus-4-1", m(15.0, 75.0, 1.5)),
        ("claude-opus-4", m(15.0, 75.0, 1.5)),
        ("claude-sonnet-5-5", m(2.0, 10.0, 0.1)),
        ("claude-sonnet-5", m(2.0, 10.0, 0.2)),
        ("claude-sonnet-4-6", m(3.0, 15.0, 0.3)),
        ("claude-sonnet-4-5", m(3.0, 15.0, 0.3)),
        ("claude-sonnet-4", m(3.0, 15.0, 0.3)),
        ("claude-3-7-sonnet", m(3.0, 15.0, 0.3)),
        ("claude-3-5-sonnet", m(3.0, 15.0, 0.3)),
        ("claude-haiku-5-5", m(0.1, 0.5, 0.01)),
        ("claude-haiku-4-5", m(1.0, 5.0, 0.1)),
        ("claude-3-5-haiku", m(0.8, 4.0, 0.08)),
        // GPT / OpenAI family.
        ("gpt-5.4", m(1.25, 10.0, 0.125)),
        ("gpt-5.4-mini", m(0.25, 2.0, 0.025)),
        ("gpt-5", m(1.25, 10.0, 0.125)),
        ("gpt-4.1", m(2.0, 8.0, 0.5)),
        ("gpt-4.1-mini", m(0.4, 1.6, 0.1)),
        ("gpt-4o", m(2.5, 10.0, 1.25)),
        ("gpt-4o-mini", m(0.15, 0.6, 0.075)),
        ("gpt-oss-120b", m(0.15, 0.6, 0.075)),
        ("gpt-oss-20b", m(0.05, 0.2, 0.025)),
        // DeepSeek family.
        ("deepseek-chat", m(0.28, 0.42, 0.028)),
        ("deepseek-reasoner", m(0.55, 2.19, 0.14)),
        ("deepseek-v3", m(0.27, 1.1, 0.07)),
        ("deepseek-r1", m(0.55, 2.19, 0.14)),
        // MiniMax family.
        ("minimax-m2.1", m(0.3, 1.2, 0.03)),
        ("minimax-m2", m(0.3, 1.2, 0.03)),
        ("minimax-text-01", m(0.2, 1.1, 0.02)),
        ("minimax-abab6.5", m(0.2, 1.1, 0.02)),
        // GLM / Zhipu family.
        ("glm-4.6", m(0.6, 2.2, 0.11)),
        ("glm-4.5", m(0.6, 2.2, 0.11)),
        ("glm-4-plus", m(0.5, 1.5, 0.1)),
        ("glm-4-air", m(0.1, 0.5, 0.02)),
        ("glm-4-flash", m(0.02, 0.1, 0.002)),
    ]
}

pub(super) fn normalize_slug(model: &str) -> Option<String> {
    let raw = model.trim().to_lowercase();
    if raw.is_empty() || raw == "unknown" || raw.starts_with("tab_") {
        return None;
    }
    let slug = raw.rsplit('/').next().unwrap_or(raw.as_str()).trim();
    if slug.is_empty() {
        None
    } else {
        Some(slug.to_string())
    }
}

fn normalize_version(value: &str) -> String {
    let chars: Vec<char> = value.chars().collect();
    let mut out = String::with_capacity(value.len());
    for (idx, ch) in chars.iter().enumerate() {
        if *ch == '.' {
            let prev_digit = idx > 0 && chars[idx - 1].is_ascii_digit();
            let next_digit = idx + 1 < chars.len() && chars[idx + 1].is_ascii_digit();
            if prev_digit && next_digit {
                out.push('-');
                continue;
            }
        }
        out.push(*ch);
    }
    out
}

pub(super) fn match_slug(slug: &str, key: &str) -> u32 {
    if key.is_empty() {
        return 0;
    }
    if slug.contains("-lite") && !key.contains("-lite") {
        return 0;
    }
    if slug == key {
        return 10_000 + key.len() as u32;
    }
    let normalized_slug = normalize_version(slug);
    let normalized_key = normalize_version(key);
    if normalized_slug == normalized_key {
        return 5_000 + key.len() as u32;
    }
    if slug.starts_with(&format!("{key}-")) || slug.starts_with(&format!("{key}:")) {
        return key.len() as u32;
    }
    if normalized_slug.starts_with(&format!("{normalized_key}-"))
        || normalized_slug.starts_with(&format!("{normalized_key}:"))
    {
        return normalized_key.len() as u32;
    }
    0
}

pub(super) fn preview_target(slug: &str) -> Option<String> {
    if slug.contains("embedding") {
        return None;
    }
    if slug.contains("claude") || slug.contains("orchestrator") {
        if contains_word(slug, "opus") {
            return Some("claude-opus-4-6".to_string());
        }
        if contains_word(slug, "sonnet") {
            return Some("claude-sonnet-4-6".to_string());
        }
        if contains_word(slug, "haiku") {
            return Some("claude-haiku-4-5".to_string());
        }
        if slug.contains("claude") {
            return None;
        }
    }
    if slug.contains("gpt-oss") {
        return Some("gpt-oss-120b".to_string());
    }
    for tier in ["neon", "argon", "carbon", "hydrogen"] {
        if slug.contains(tier) && (slug.contains("gemini") || slug.contains("orchestrator")) {
            return Some(format!("gemini-4-{tier}"));
        }
    }
    if slug.contains("gemini") || slug.contains("orchestrator") {
        return Some(if slug.contains("flash") {
            "gemini-3.8-flash".to_string()
        } else {
            "gemini-3.1-pro".to_string()
        });
    }
    if slug.contains("deepseek") {
        return Some("deepseek-chat".to_string());
    }
    if slug.contains("minimax") {
        return Some("minimax-m2".to_string());
    }
    if slug.contains("glm") || slug.starts_with("z-ai") {
        return Some("glm-4.6".to_string());
    }
    if slug.contains("gpt") {
        return Some("gpt-5.4".to_string());
    }
    None
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let is_word = |ch: char| ch.is_ascii_alphanumeric();
    for (start, _) in haystack.match_indices(needle) {
        let before_ok = haystack[..start]
            .chars()
            .next_back()
            .map_or(true, |ch| !is_word(ch));
        let after = start + needle.len();
        let after_ok = haystack[after..]
            .chars()
            .next()
            .map_or(true, |ch| !is_word(ch));
        if before_ok && after_ok {
            return true;
        }
    }
    false
}
