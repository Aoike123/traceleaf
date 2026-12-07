//! Built-in public list pricing, long-context tiers, cache multipliers,
//! subscription-pool discounts, and the Exit Gate #3 billing invariant.
//!
//! Exit Gate #3: `output_tokens` and `reasoning_tokens` are priced, stored and
//! summed as two independent streams.  They are never added together into a
//! single "billable output" field.  The call total is the sum of the separate
//! line items, so reasoning can never be double-counted.

mod models;
pub use models::builtin_models;
use models::{match_slug, normalize_slug, preview_target};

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

    pub fn try_new(input: f64, output: f64, cache_read: f64) -> Result<Self, PricingError> {
        let pricing = Self::new(input, output, cache_read);
        pricing.validate("")?;
        Ok(pricing)
    }

    pub fn validate(&self, model: &str) -> Result<(), PricingError> {
        validate_pricing(self, model)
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
                .is_some_and(|tier| prompt_tokens > tier.threshold),
        };
        if use_tier && let Some(tier) = &self.long_context {
            return EffectiveRates {
                input: tier.input,
                output: tier.output,
                cache_read: tier.cache_read,
                cache_write: tier.cache_write,
                long_context_applied: true,
            };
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

    pub fn with_long_context(mut self, long_context: Option<bool>) -> Self {
        self.long_context = long_context;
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
#[serde(try_from = "RawPricingCatalog")]
pub struct PricingCatalog {
    models: BTreeMap<String, ModelPricing>,
    /// Multiplier applied to the whole call total. `1.0` means list price.
    pool_discounts: BTreeMap<String, f64>,
}

#[derive(Deserialize)]
struct RawPricingCatalog {
    models: BTreeMap<String, ModelPricing>,
    #[serde(default)]
    pool_discounts: BTreeMap<String, f64>,
}

impl TryFrom<RawPricingCatalog> for PricingCatalog {
    type Error = PricingError;

    fn try_from(raw: RawPricingCatalog) -> Result<Self, Self::Error> {
        let mut catalog = Self::empty();
        for (name, price) in raw.models {
            catalog.try_insert_model(name, price)?;
        }
        for (pool_id, multiplier) in raw.pool_discounts {
            catalog.set_pool_discount(pool_id, multiplier);
        }
        Ok(catalog)
    }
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
        self.models.insert(name.into().trim().to_lowercase(), price)
    }

    pub fn try_insert_model(
        &mut self,
        name: impl Into<String>,
        price: ModelPricing,
    ) -> Result<Option<ModelPricing>, PricingError> {
        let normalized = name.into().trim().to_lowercase();
        if normalized.is_empty() {
            return Err(PricingError::InvalidRate(normalized));
        }
        validate_pricing(&price, &normalized)?;
        Ok(self.models.insert(normalized, price))
    }

    pub fn with_model(mut self, name: impl Into<String>, price: ModelPricing) -> Self {
        self.insert_model(name, price);
        self
    }

    pub fn try_with_model(
        mut self,
        name: impl Into<String>,
        price: ModelPricing,
    ) -> Result<Self, PricingError> {
        self.try_insert_model(name, price)?;
        Ok(self)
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

    pub fn models(&self) -> &BTreeMap<String, ModelPricing> {
        &self.models
    }

    pub fn pool_discounts(&self) -> &BTreeMap<String, f64> {
        &self.pool_discounts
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
        if !subtotal.is_finite() || !total.is_finite() {
            return Err(PricingError::InvalidRate(request.model.to_string()));
        }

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
        if best_score > 0 { best } else { None }
    }
}

fn validate_pricing(price: &ModelPricing, model: &str) -> Result<(), PricingError> {
    let finite = |value: f64| value.is_finite() && value >= 0.0;
    if finite(price.input)
        && finite(price.output)
        && finite(price.cache_read)
        && finite(price.cache_write)
        && price.long_context.as_ref().is_none_or(|tier| {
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
    ((tokens as f64) / TOKENS_PER_MILLION) * rate_per_million
}

#[cfg(test)]
mod tests;
