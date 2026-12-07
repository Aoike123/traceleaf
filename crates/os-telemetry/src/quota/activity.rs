//! Activity windows count each ledger identity once and keep reasoning tokens separate.

use crate::{LlmCallTelemetry, MediaJobTelemetry, finite_non_negative};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, HashSet};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize, Default)]
pub enum ActivityRange {
    #[serde(rename = "today")]
    Today,
    #[serde(rename = "7d")]
    Days7,
    #[serde(rename = "30d")]
    Days30,
    #[serde(rename = "all")]
    #[default]
    All,
}

impl ActivityRange {
    pub const ALL: [Self; 4] = [Self::Today, Self::Days7, Self::Days30, Self::All];
    pub const D7: Self = Self::Days7;
    pub const D30: Self = Self::Days30;
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Today => "today",
            Self::Days7 => "7d",
            Self::Days30 => "30d",
            Self::All => "all",
        }
    }

    pub fn cutoff_ms(self, now_ms: i64) -> i64 {
        const DAY_MS: i64 = 24 * 60 * 60 * 1_000;
        match self {
            Self::Today => now_ms.saturating_sub(DAY_MS),
            Self::Days7 => now_ms.saturating_sub(7 * DAY_MS),
            Self::Days30 => now_ms.saturating_sub(30 * DAY_MS),
            Self::All => i64::MIN,
        }
    }
}

impl PartialEq<&str> for ActivityRange {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

#[derive(Clone, Debug, Default, PartialEq, Serialize, Deserialize)]
pub struct ActivityTotals {
    pub llm_cost_usd: f64,
    pub media_cost_usd: f64,
    pub total_cost_usd: f64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub call_count: u64,
    pub media_job_count: u64,
}

impl ActivityTotals {
    pub fn add_llm(&mut self, call: &LlmCallTelemetry) {
        let cost = call.cost_usd.map_or(0.0, finite_non_negative);
        self.llm_cost_usd += cost;
        self.total_cost_usd += cost;
        self.input_tokens = self.input_tokens.saturating_add(call.input_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(call.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(call.cache_write_tokens);
        self.output_tokens = self.output_tokens.saturating_add(call.output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(call.reasoning_tokens);
        self.call_count = self.call_count.saturating_add(1);
    }

    pub fn add_media(&mut self, job: &MediaJobTelemetry) {
        let cost = job.cost_usd.map_or(0.0, finite_non_negative);
        self.media_cost_usd += cost;
        self.total_cost_usd += cost;
        self.media_job_count = self.media_job_count.saturating_add(1);
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivityBucket {
    pub range: ActivityRange,
    pub cutoff_ms: i64,
    pub end_ms: i64,
    pub llm_cost_usd: f64,
    pub media_cost_usd: f64,
    pub total_cost_usd: f64,
    pub input_tokens: u64,
    pub cache_read_tokens: u64,
    pub cache_write_tokens: u64,
    pub output_tokens: u64,
    pub reasoning_tokens: u64,
    pub call_count: u64,
    pub media_job_count: u64,
    pub by_studio: BTreeMap<String, ActivityTotals>,
    pub by_model: BTreeMap<String, ActivityTotals>,
    pub by_deliverable: BTreeMap<String, ActivityTotals>,
}

impl ActivityBucket {
    pub fn new(range: ActivityRange, now_ms: i64) -> Self {
        Self {
            range,
            cutoff_ms: range.cutoff_ms(now_ms),
            end_ms: now_ms,
            llm_cost_usd: 0.0,
            media_cost_usd: 0.0,
            total_cost_usd: 0.0,
            input_tokens: 0,
            cache_read_tokens: 0,
            cache_write_tokens: 0,
            output_tokens: 0,
            reasoning_tokens: 0,
            call_count: 0,
            media_job_count: 0,
            by_studio: BTreeMap::new(),
            by_model: BTreeMap::new(),
            by_deliverable: BTreeMap::new(),
        }
    }
    pub fn add_llm(&mut self, call: &LlmCallTelemetry) {
        let cost = call.cost_usd.map_or(0.0, finite_non_negative);
        self.llm_cost_usd += cost;
        self.total_cost_usd += cost;
        self.input_tokens = self.input_tokens.saturating_add(call.input_tokens);
        self.cache_read_tokens = self
            .cache_read_tokens
            .saturating_add(call.cache_read_tokens);
        self.cache_write_tokens = self
            .cache_write_tokens
            .saturating_add(call.cache_write_tokens);
        self.output_tokens = self.output_tokens.saturating_add(call.output_tokens);
        self.reasoning_tokens = self.reasoning_tokens.saturating_add(call.reasoning_tokens);
        self.call_count = self.call_count.saturating_add(1);

        with_entry(&mut self.by_studio, &call.studio_id, |t| t.add_llm(call));
        with_entry(&mut self.by_model, &call.model, |t| t.add_llm(call));
        let deliverable = call.deliverable_id.as_deref().unwrap_or("(unbound)");
        with_entry(&mut self.by_deliverable, deliverable, |t| t.add_llm(call));
    }

    pub fn add_media(&mut self, job: &MediaJobTelemetry) {
        let cost = job.cost_usd.map_or(0.0, finite_non_negative);
        self.media_cost_usd += cost;
        self.total_cost_usd += cost;
        self.media_job_count = self.media_job_count.saturating_add(1);

        with_entry(&mut self.by_studio, &job.studio_id, |t| t.add_media(job));
        if let Some(model) = job.model.as_deref() {
            with_entry(&mut self.by_model, model, |t| t.add_media(job));
        }
        let deliverable = job.deliverable_id.as_deref().unwrap_or("(unbound)");
        with_entry(&mut self.by_deliverable, deliverable, |t| t.add_media(job));
    }
}

fn with_entry(
    map: &mut BTreeMap<String, ActivityTotals>,
    key: &str,
    update: impl FnOnce(&mut ActivityTotals),
) {
    if let Some(existing) = map.get_mut(key) {
        update(existing);
    } else {
        let mut totals = ActivityTotals::default();
        update(&mut totals);
        map.insert(key.to_owned(), totals);
    }
}

impl Default for ActivityBucket {
    fn default() -> Self {
        Self::new(ActivityRange::All, 0)
    }
}

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ActivityBuckets {
    pub today: ActivityBucket,
    pub d7: ActivityBucket,
    pub d30: ActivityBucket,
    pub all: ActivityBucket,
}

impl Default for ActivityBuckets {
    fn default() -> Self {
        Self {
            today: ActivityBucket::new(ActivityRange::Today, 0),
            d7: ActivityBucket::new(ActivityRange::Days7, 0),
            d30: ActivityBucket::new(ActivityRange::Days30, 0),
            all: ActivityBucket::new(ActivityRange::All, 0),
        }
    }
}

impl ActivityBuckets {
    pub fn as_array(&self) -> [&ActivityBucket; 4] {
        [&self.today, &self.d7, &self.d30, &self.all]
    }

    pub fn iter(&self) -> std::array::IntoIter<&ActivityBucket, 4> {
        self.as_array().into_iter()
    }

    pub fn into_vec(self) -> Vec<ActivityBucket> {
        vec![self.today, self.d7, self.d30, self.all]
    }
}

/// Aggregates LLM and media telemetry into the four CFO activity windows.
/// Duplicate `dedupe_key` values are counted exactly once per window.
pub fn activity_buckets(
    llm_calls: &[LlmCallTelemetry],
    media_jobs: &[MediaJobTelemetry],
    now_ms: i64,
) -> ActivityBuckets {
    let build = |range: ActivityRange| {
        let mut bucket = ActivityBucket::new(range, now_ms);
        let mut seen_dedupe: HashSet<&str> = HashSet::new();
        for call in llm_calls {
            if call.created_at_ms < bucket.cutoff_ms {
                continue;
            }
            if !seen_dedupe.insert(call.dedupe_key.as_str()) {
                continue;
            }
            bucket.add_llm(call);
        }
        let mut seen_jobs: HashSet<&str> = HashSet::new();
        for job in media_jobs {
            if job.created_at_ms < bucket.cutoff_ms {
                continue;
            }
            if !seen_jobs.insert(job.job_id.as_str()) {
                continue;
            }
            bucket.add_media(job);
        }
        bucket
    };

    // Construct in chronological order so the derive/Default path is never used
    // for a range that carries a stale cutoff.
    let today = build(ActivityRange::Today);
    let d7 = build(ActivityRange::Days7);
    let d30 = build(ActivityRange::Days30);
    let all = build(ActivityRange::All);
    ActivityBuckets {
        today,
        d7,
        d30,
        all,
    }
}

pub fn activity_bucket(
    range: ActivityRange,
    llm_calls: &[LlmCallTelemetry],
    media_jobs: &[MediaJobTelemetry],
    now_ms: i64,
) -> ActivityBucket {
    let buckets = activity_buckets(llm_calls, media_jobs, now_ms);
    match range {
        ActivityRange::Today => buckets.today,
        ActivityRange::Days7 => buckets.d7,
        ActivityRange::Days30 => buckets.d30,
        ActivityRange::All => buckets.all,
    }
}
