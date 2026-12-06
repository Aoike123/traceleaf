//! Built-in public list pricing, long-context tiers, cache multipliers,
//! subscription-pool discounts, and the Exit Gate #3 billing invariant.
//!
//! Exit Gate #3: `output_tokens` and `reasoning_tokens` are priced, stored and
//! summed as two independent streams.  They are never added together into a
//! single "billable output" field.  The call total is the sum of the separate
//! line items, so reasoning can never be double-counted.

use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use thiserror::Error;

pub const TOKENS_PER_MILLION: f64 = 1_000_000.0;
pub const LONG_CONTEXT_THRESHOLD: u64 = 200_000;
pub const DEFAULT_CACHE_READ_MULTIPLIER: f64 = 0.1;
pub const DEFAULT_CACHE_WRITE_MULTIPLIER: f64 = 1.25;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct LongContextTier {
    pub threshold: u64,
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ModelPricing {
    /// USD per one million prompt tokens.
    pub input: f64,
    /// USD per one million output tokens.
    pub output: f64,
    /// USD per one million cache-read tokens.
    pub cache_read: f64,
    /// USD per one million cache-write tokens.
    pub cache_write: f64,
    pub long_context: Option<LongContextTier>,
}

/// Alias kept for integrations that call this structure "rates".
pub type TokenRates = ModelPricing;

impl ModelPricing {
    pub fn new(input: f64, output: f64, cache_read: f64) -> Self {
        Self {
            input,
            output,
            cache_read,
            cache_write: input * DEFAULT_CACHE_WRITE_MULTIPLIER,
            long_context: None,
        }
    }

    pub fn with_cache_write(mut self, cache_write: f64) -> Self {
        self.cache_write = cache_write;
        self
    }

    pub fn with_long_context(
        mut self,
        threshold: u64,
        input: f64,
        output: f64,
        cache_read: f64,
    ) -> Self {
        self.long_context = Some(LongContextTier {
            threshold,
            input,
            output,
            cache_read,
            cache_write: input * DEFAULT_CACHE_WRITE_MULTIPLIER,
        });
        self
    }

    pub fn cache_read_multiplier(&self) -> f64 {
        if self.input > 0.0 {
            self.cache_read / self.input
        } else {
            DEFAULT_CACHE_READ_MULTIPLIER
        }
    }

    pub fn cache_write_multiplier(&self) -> f64 {
        if self.input > 0.0 {
            self.cache_write / self.input
        } else {
            DEFAULT_CACHE_WRITE_MULTIPLIER
        }
    }

    /// Resolves the tier that applies to a call.  The prompt size is
    /// `input + cache_read`, matching the agy-lens long-context rule.
    pub fn effective_rates(
        &self,
        prompt_tokens: u64,
        long_context: Option<bool>,
    ) -> EffectiveRates {
        let use_tier = match long_context {
            Some(forced) => forced,
            None => self
                .long_context
                .as_ref()
                .map(|tier| prompt_tokens > tier.threshold)
                .unwrap_or(false),
        };
        if use_tier {
            if let Some(tier) = &self.long_context {
                return EffectiveRates {
                    input: tier.input,
                    output: tier.output,
                    cache_read: tier.cache_read,
                    cache_write: tier.cache_write,
                    long_context_applied: true,
                };
            }
        }
        EffectiveRates {
            input: self.input,
            output: self.output,
            cache_read: self.cache_read,
            cache_write: self.cache_write,
            long_context_applied: false,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Serialize, Deserialize)]
pub struct EffectiveRates {
    pub input: f64,
    pub output: f64,
    pub cache_read: f64,
    pub cache_write: f64,
    pub long_context_applied: bool,
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CallCostBreakdown {
    pub model: String,
    pub matched_model: String,
    pub estimated: bool,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    /// Kept strictly separate from `reasoning_tokens`.
    pub output_tokens: u64,
    /// Kept strictly separate from `output_tokens`.
    pub reasoning_tokens: u64,
    pub input_cost_usd: f64,
    pub output_cost_usd: f64,
    pub reasoning_cost_usd: f64,
    pub cache_read_cost_usd: f64,
    pub cache_write_cost_usd: f64,
    /// Sum before pool discount.
    pub subtotal_usd: f64,
    pub pool_discount_multiplier: f64,
    /// Sum of the five discounted component line items.
    pub total_usd: f64,
    pub long_context_applied: bool,
}

impl CallCostBreakdown {
    /// Returns `(output_cost_usd, reasoning_cost_usd)` as independent streams.
    pub fn output_stream_costs(&self) -> (f64, f64) {
        (self.output_cost_usd, self.reasoning_cost_usd)
    }

    pub fn component_sum_usd(&self) -> f64 {
        self.input_cost_usd
            + self.output_cost_usd
            + self.reasoning_cost_usd
            + self.cache_read_cost_usd
            + self.cache_write_cost_usd
    }

    pub fn total(&self) -> f64 {
        self.total_usd
    }

    pub fn output_cost(&self) -> f64 {
        self.output_cost_usd
    }

    pub fn reasoning_cost(&self) -> f64 {
        self.reasoning_cost_usd
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct CostRequest<'a> {
    pub model: &'a str,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    /// `Some(true)` forces the long-context tier, `Some(false)` disables it,
    /// `None` derives the decision from prompt size.
    pub long_context: Option<bool>,
    pub pool_id: Option<&'a str>,
}

impl<'a> CostRequest<'a> {
    pub fn new(model: &'a str) -> Self {
        Self {
            model,
            input_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            long_context: None,
            pool_id: None,
        }
    }

    pub fn with_usage(
        mut self,
        input_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        output_tokens: u64,
        reasoning_tokens: u64,
    ) -> Self {
        self.input_tokens = input_tokens;
        self.cache_read_tokens = cache_read_tokens;
        self.cache_write_tokens = cache_write_tokens;
        self.output_tokens = output_tokens;
        self.reasoning_tokens = reasoning_tokens;
        self
    }

    pub fn with_pool(mut self, pool_id: &'a str) -> Self {
        self.pool_id = Some(pool_id);
        self
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct ResolvedPrice<'a> {
    pub matched_model: &'a str,
    pub pricing: &'a ModelPricing,
    /// True when an unknown/preview id was estimated from its family.
    pub estimated: bool,
}

#[derive(Debug, Error)]
pub enum PricingError {
    #[error("unknown model pricing: {0}")]
    UnknownModel(String),
    #[error("invalid pricing rate for model {0}")]
    InvalidRate(String),
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct PricingCatalog {
    pub models: BTreeMap<String, ModelPricing>,
    /// Multiplier applied to the whole call total. `1.0` means list price.
    pub pool_discounts: BTreeMap<String, f64>,
}

impl Default for PricingCatalog {
    fn default() -> Self {
        Self::builtin()
    }
}

impl PricingCatalog {
    /// Catalog with all built-in public list prices.
    pub fn new() -> Self {
        Self::builtin()
    }

    pub fn empty() -> Self {
        Self {
            models: BTreeMap::new(),
            pool_discounts: BTreeMap::new(),
        }
    }

    pub fn builtin() -> Self {
        let mut catalog = Self::empty();
        for (name, price) in builtin_models() {
            catalog.models.insert(name.to_string(), price);
        }
        catalog
    }

    pub fn insert_model(
        &mut self,
        name: impl Into<String>,
        price: ModelPricing,
    ) -> Option<ModelPricing> {
        self.models.insert(name.into().to_lowercase(), price)
    }

    pub fn with_model(mut self, name: impl Into<String>, price: ModelPricing) -> Self {
        self.insert_model(name, price);
        self
    }

    /// Sets a pool discount. Non-finite and negative multipliers fall back to
    /// list price (`1.0`) rather than poisoning every future calculation.
    pub fn set_pool_discount(&mut self, pool_id: impl Into<String>, multiplier: f64) {
        let value = if multiplier.is_finite() && multiplier >= 0.0 {
            multiplier
        } else {
            1.0
        };
        self.pool_discounts.insert(pool_id.into(), value);
    }

    pub fn with_pool_discount(mut self, pool_id: impl Into<String>, multiplier: f64) -> Self {
        self.set_pool_discount(pool_id, multiplier);
        self
    }

    pub fn pool_discount(&self, pool_id: Option<&str>) -> f64 {
        pool_id
            .and_then(|id| self.pool_discounts.get(id).copied())
            .filter(|value| value.is_finite() && *value >= 0.0)
            .unwrap_or(1.0)
    }

    /// Resolves direct matches first, then preview-family fallbacks.
    pub fn resolve(&self, model: &str) -> Option<ResolvedPrice<'_>> {
        let slug = normalize_slug(model)?;
        if let Some((matched, pricing)) = self.lookup_direct(&slug) {
            return Some(ResolvedPrice {
                matched_model: matched,
                pricing,
                estimated: false,
            });
        }
        let target = preview_target(&slug)?;
        let (matched, pricing) = self.lookup_direct(&target)?;
        Some(ResolvedPrice {
            matched_model: matched,
            pricing,
            estimated: true,
        })
    }

    pub fn price_for(&self, model: &str) -> Option<&ModelPricing> {
        self.resolve(model).map(|resolved| resolved.pricing)
    }

    /// Alias for integrations that call the operation a lookup.
    pub fn lookup(&self, model: &str) -> Option<&ModelPricing> {
        self.price_for(model)
    }

    pub fn rates(&self) -> &BTreeMap<String, ModelPricing> {
        &self.models
    }

    /// Convenience method for callers that already have the official cost.
    pub fn cost(
        &self,
        model: &str,
        input_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        output_tokens: u64,
        reasoning_tokens: u64,
    ) -> Result<CallCostBreakdown, PricingError> {
        let request = CostRequest::new(model).with_usage(
            input_tokens,
            cache_read_tokens,
            cache_write_tokens,
            output_tokens,
            reasoning_tokens,
        );
        self.cost_with_options(&request)
    }

    /// Option-returning convenience for UI code that treats unknown models as
    /// "not estimated" rather than a hard error.
    pub fn cost_usd(
        &self,
        model: &str,
        input_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        output_tokens: u64,
        reasoning_tokens: u64,
    ) -> Option<f64> {
        self.cost(
            model,
            input_tokens,
            cache_read_tokens,
            cache_write_tokens,
            output_tokens,
            reasoning_tokens,
        )
        .ok()
        .map(|breakdown| breakdown.total_usd)
    }

    pub fn try_cost_usd(
        &self,
        model: &str,
        input_tokens: u64,
        cache_read_tokens: u64,
        cache_write_tokens: u64,
        output_tokens: u64,
        reasoning_tokens: u64,
    ) -> Option<f64> {
        self.cost_usd(
            model,
            input_tokens,
            cache_read_tokens,
            cache_write_tokens,
            output_tokens,
            reasoning_tokens,
        )
    }

    pub fn cost_with_options(
        &self,
        request: &CostRequest<'_>,
    ) -> Result<CallCostBreakdown, PricingError> {
        let resolved = self
            .resolve(request.model)
            .ok_or_else(|| PricingError::UnknownModel(request.model.to_string()))?;
        let pricing = resolved.pricing;
        validate_pricing(pricing, request.model)?;

        let prompt_tokens = request
            .input_tokens
            .saturating_add(request.cache_read_tokens);
        let rates = pricing.effective_rates(prompt_tokens, request.long_context);
        let discount = self.pool_discount(request.pool_id);

        let raw_input = per_million(request.input_tokens, rates.input);
        let raw_output = per_million(request.output_tokens, rates.output);
        // Reasoning is priced at the output rate but lives on its own line.
        let raw_reasoning = per_million(request.reasoning_tokens, rates.output);
        let raw_cache_read = per_million(request.cache_read_tokens, rates.cache_read);
        let raw_cache_write = per_million(request.cache_write_tokens, rates.cache_write);
        let subtotal = raw_input + raw_output + raw_reasoning + raw_cache_read + raw_cache_write;

        let input_cost = raw_input * discount;
        let output_cost = raw_output * discount;
        let reasoning_cost = raw_reasoning * discount;
        let cache_read_cost = raw_cache_read * discount;
        let cache_write_cost = raw_cache_write * discount;
        let total = input_cost + output_cost + reasoning_cost + cache_read_cost + cache_write_cost;

        Ok(CallCostBreakdown {
            model: request.model.to_string(),
            matched_model: resolved.matched_model.to_string(),
            estimated: resolved.estimated,
            input_tokens: request.input_tokens,
            cache_read_tokens: request.cache_read_tokens,
            cache_write_tokens: request.cache_write_tokens,
            output_tokens: request.output_tokens,
            reasoning_tokens: request.reasoning_tokens,
            input_cost_usd: input_cost,
            output_cost_usd: output_cost,
            reasoning_cost_usd: reasoning_cost,
            cache_read_cost_usd: cache_read_cost,
            cache_write_cost_usd: cache_write_cost,
            subtotal_usd: subtotal,
            pool_discount_multiplier: discount,
            total_usd: total,
            long_context_applied: rates.long_context_applied,
        })
    }

    fn lookup_direct(&self, slug: &str) -> Option<(&str, &ModelPricing)> {
        let mut best_score = 0u32;
        let mut best: Option<(&str, &ModelPricing)> = None;
        for (key, price) in &self.models {
            let score = match_slug(slug, key);
            if score > best_score {
                best_score = score;
                best = Some((key.as_str(), price));
            }
        }
        if best_score >= 5_000 {
            best
        } else if best_score > 0 {
            best
        } else {
            None
        }
    }
}

fn validate_pricing(price: &ModelPricing, model: &str) -> Result<(), PricingError> {
    let finite = |value: f64| value.is_finite() && value >= 0.0;
    if finite(price.input)
        && finite(price.output)
        && finite(price.cache_read)
        && finite(price.cache_write)
        && price.long_context.as_ref().map_or(true, |tier| {
            finite(tier.input)
                && finite(tier.output)
                && finite(tier.cache_read)
                && finite(tier.cache_write)
        })
    {
        Ok(())
    } else {
        Err(PricingError::InvalidRate(model.to_string()))
    }
}

fn per_million(tokens: u64, rate_per_million: f64) -> f64 {
    (tokens as f64) * rate_per_million / TOKENS_PER_MILLION
}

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

fn normalize_slug(model: &str) -> Option<String> {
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

fn match_slug(slug: &str, key: &str) -> u32 {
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

fn preview_target(slug: &str) -> Option<String> {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn builtin_catalog_covers_all_requested_families_and_preview_fallbacks() {
        let catalog = PricingCatalog::builtin();
        for id in [
            "claude-sonnet-4-6",
            "gemini-3.1-pro",
            "gpt-5.4",
            "deepseek-reasoner",
            "minimax-m2",
            "glm-4.6",
        ] {
            assert!(catalog.price_for(id).is_some(), "missing {id}");
        }
        let preview = catalog
            .resolve("vendor/orchestrator-sonnet-preview")
            .unwrap();
        assert!(preview.estimated);
        assert_eq!(preview.matched_model, "claude-sonnet-4-6");
        let version = catalog
            .resolve("anthropic/claude-sonnet-4-6-2026-01-01")
            .unwrap();
        assert_eq!(version.matched_model, "claude-sonnet-4-6");
    }

    #[test]
    fn long_context_tier_uses_prompt_input_plus_cache_read() {
        let catalog = PricingCatalog::builtin();
        let base = catalog
            .cost("gemini-3.1-pro", 100_000, 0, 0, 10_000, 0)
            .unwrap();
        assert!(!base.long_context_applied);
        assert!((base.input_cost_usd - 0.2).abs() < 1e-12);
        assert!((base.output_cost_usd - 0.12).abs() < 1e-12);

        let tiered = catalog
            .cost("gemini-3.1-pro", 199_000, 2_000, 0, 10_000, 0)
            .unwrap();
        assert!(tiered.long_context_applied);
        assert!((tiered.input_cost_usd - 0.796).abs() < 1e-12);
        assert!((tiered.output_cost_usd - 0.18).abs() < 1e-12);

        let forced = catalog
            .cost_with_options(
                &CostRequest::new("gemini-3.1-pro")
                    .with_usage(10, 0, 0, 100, 0)
                    .with_pool("pool"),
            )
            .unwrap();
        assert!(!forced.long_context_applied);
        let mut req = CostRequest::new("gemini-3.1-pro").with_usage(10, 0, 0, 100, 0);
        req.long_context = Some(true);
        assert!(
            catalog
                .cost_with_options(&req)
                .unwrap()
                .long_context_applied
        );
    }

    #[test]
    fn exit_gate_3_output_and_reasoning_are_billed_and_summed_separately() {
        let mut catalog = PricingCatalog::empty();
        catalog.insert_model(
            "test-model",
            ModelPricing::new(1.0, 10.0, 0.1).with_cache_write(1.25),
        );
        let cost = catalog
            .cost("test-model", 1_000_000, 200_000, 100_000, 100_000, 50_000)
            .unwrap();

        assert_eq!(cost.output_tokens, 100_000);
        assert_eq!(cost.reasoning_tokens, 50_000);
        assert!((cost.output_cost_usd - 1.0).abs() < 1e-12);
        assert!((cost.reasoning_cost_usd - 0.5).abs() < 1e-12);
        assert!((cost.input_cost_usd - 1.0).abs() < 1e-12);
        assert!((cost.cache_read_cost_usd - 0.02).abs() < 1e-12);
        assert!((cost.cache_write_cost_usd - 0.125).abs() < 1e-12);
        assert!((cost.total_usd - 2.645).abs() < 1e-12);
        // The total equals the sum of the *five* independent component lines.
        assert!((cost.total_usd - cost.component_sum_usd()).abs() < 1e-12);
        assert!((cost.total_usd - (1.0 + 1.0 + 0.5 + 0.02 + 0.125)).abs() < 1e-12);
    }

    #[test]
    fn pool_discount_multiplier_applies_to_every_separate_line_item() {
        let mut catalog = PricingCatalog::empty();
        catalog.insert_model("m", ModelPricing::new(2.0, 20.0, 0.2));
        catalog.set_pool_discount("sub_pool", 0.5);
        let cost = catalog
            .cost_with_options(
                &CostRequest::new("m")
                    .with_usage(1_000_000, 0, 0, 100_000, 40_000)
                    .with_pool("sub_pool"),
            )
            .unwrap();
        assert_eq!(cost.pool_discount_multiplier, 0.5);
        assert!((cost.output_cost_usd - 1.0).abs() < 1e-12);
        assert!((cost.reasoning_cost_usd - 0.4).abs() < 1e-12);
        assert!((cost.total_usd - 2.4).abs() < 1e-12);
        assert!((cost.total_usd - cost.component_sum_usd()).abs() < 1e-12);
    }

    #[test]
    fn cache_multipliers_are_derived_from_input_rate() {
        let price = ModelPricing::new(4.0, 20.0, 0.2);
        assert!((price.cache_read_multiplier() - 0.05).abs() < 1e-12);
        assert!((price.cache_write_multiplier() - 1.25).abs() < 1e-12);
    }
}
