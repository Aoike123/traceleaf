//! 100-dot context-window allocation.
//!
//! The allocator is deliberately deterministic and uses exact integer
//! largest-remainder apportionment.  It mirrors the CFO cockpit contract:
//! every breakdown always yields exactly 100 dots, including zero-window,
//! tiny and overflow cases.

use crate::ContextBreakdown;
use serde::{Deserialize, Serialize};

/// The eight token buckets plus the synthetic free-capacity bucket.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextDotKey {
    SystemPrompt,
    StudioGuide,
    StudioState,
    ToolsSchema,
    SkillsSop,
    Subagents,
    ChatHistory,
    ToolResults,
    Free,
}

impl ContextDotKey {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::SystemPrompt => "system_prompt",
            Self::StudioGuide => "studio_guide",
            Self::StudioState => "studio_state",
            Self::ToolsSchema => "tools_schema",
            Self::SkillsSop => "skills_sop",
            Self::Subagents => "subagents",
            Self::ChatHistory => "chat_history",
            Self::ToolResults => "tool_results",
            Self::Free => "free",
        }
    }
}

impl PartialEq<&str> for ContextDotKey {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// Static system material versus dynamic conversation material.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextDotKind {
    Static,
    Dynamic,
    Free,
}

impl ContextDotKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Static => "static",
            Self::Dynamic => "dynamic",
            Self::Free => "free",
        }
    }
}

impl PartialEq<&str> for ContextDotKind {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// UI-facing classification of the current context window.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ContextWindowMode {
    Normal,
    ZeroWindow,
    Tiny,
    Overflow,
}

impl ContextWindowMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Normal => "normal",
            Self::ZeroWindow => "zero_window",
            Self::Tiny => "tiny",
            Self::Overflow => "overflow",
        }
    }
}

impl PartialEq<&str> for ContextWindowMode {
    fn eq(&self, other: &&str) -> bool {
        self.as_str() == *other
    }
}

/// One coloured segment of the 100-dot matrix.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextDotSegment {
    pub key: ContextDotKey,
    pub label: String,
    pub tokens: u64,
    /// Always in `0..=100`, and the whole vector sums to exactly 100.
    pub dots: usize,
    pub color: String,
    pub kind: ContextDotKind,
}

impl ContextDotSegment {
    pub fn is_dynamic(&self) -> bool {
        self.kind == ContextDotKind::Dynamic
    }

    pub fn is_static(&self) -> bool {
        self.kind == ContextDotKind::Static
    }

    pub fn is_free(&self) -> bool {
        self.key == ContextDotKey::Free
    }

    pub fn key_str(&self) -> &'static str {
        self.key.as_str()
    }
}

/// Detailed allocation result, useful for the CFO API/JSON layer.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub struct ContextDotAllocation {
    pub mode: ContextWindowMode,
    pub window_tokens: u64,
    pub used_tokens: u64,
    pub free_tokens: u64,
    pub segments: Vec<ContextDotSegment>,
    pub total_dots: usize,
    pub static_dots: usize,
    pub dynamic_dots: usize,
    pub free_dots: usize,
}

const META: [(ContextDotKey, &str, &str, ContextDotKind); 8] = [
    (
        ContextDotKey::SystemPrompt,
        "系统提示",
        "#5D6B82",
        ContextDotKind::Static,
    ),
    (
        ContextDotKey::StudioGuide,
        "工作室指南",
        "#4B8B88",
        ContextDotKind::Static,
    ),
    (
        ContextDotKey::StudioState,
        "工作区状态",
        "#38A39D",
        ContextDotKind::Static,
    ),
    (
        ContextDotKey::ToolsSchema,
        "工具 Schema",
        "#7D6BA8",
        ContextDotKind::Static,
    ),
    (
        ContextDotKey::SkillsSop,
        "SOP / 做法",
        "#B88940",
        ContextDotKind::Static,
    ),
    (
        ContextDotKey::Subagents,
        "子员工",
        "#C87846",
        ContextDotKind::Static,
    ),
    (
        ContextDotKey::ChatHistory,
        "对话历史",
        "#E59A38",
        ContextDotKind::Dynamic,
    ),
    (
        ContextDotKey::ToolResults,
        "工具结果",
        "#E0483E",
        ContextDotKind::Dynamic,
    ),
];

const FREE_LABEL: &str = "空闲窗口";
const FREE_COLOR: &str = "rgba(158, 167, 181, 0.16)";

fn tokens_of(breakdown: &ContextBreakdown) -> [u64; 8] {
    [
        breakdown.system_prompt,
        breakdown.studio_guide,
        breakdown.studio_state,
        breakdown.tools_schema,
        breakdown.skills_sop,
        breakdown.subagents,
        breakdown.chat_history,
        breakdown.tool_results,
    ]
}

/// Classifies a context window for presentation and downstream alerts.
pub fn context_window_mode(breakdown: &ContextBreakdown) -> ContextWindowMode {
    let used: u128 = tokens_of(breakdown).iter().map(|v| *v as u128).sum();
    if breakdown.context_window == 0 {
        ContextWindowMode::ZeroWindow
    } else if used > breakdown.context_window as u128 {
        ContextWindowMode::Overflow
    } else if breakdown.context_window < 100 || (used > 0 && used < 100) {
        ContextWindowMode::Tiny
    } else {
        ContextWindowMode::Normal
    }
}

/// Largest-remainder 100-dot allocation, ported from the agy-lens context grid.
///
/// `total_tokens` is intentionally not used as the denominator: the eight
/// mutually exclusive bucket values are the source of truth, exactly like the
/// reference implementation.  A non-zero `context_window` is the denominator
/// unless usage overflows it; in that case the observed usage becomes the
/// denominator and the free bucket receives zero dots.
pub fn allocate_context_dots(breakdown: &ContextBreakdown) -> Vec<ContextDotSegment> {
    allocate_context(breakdown).segments
}

/// Same allocation as [`allocate_context_dots`], with mode and roll-up totals.
pub fn allocate_context(breakdown: &ContextBreakdown) -> ContextDotAllocation {
    let mode = context_window_mode(breakdown);
    let tokens = tokens_of(breakdown);
    let used_sum: u128 = tokens.iter().map(|v| *v as u128).sum();

    if breakdown.context_window == 0 {
        let mut dots = [0; 9];
        dots[META.len()] = 100;
        let segments = build_segments(&tokens, &dots, 0);
        return ContextDotAllocation {
            mode,
            window_tokens: 0,
            used_tokens: 0,
            free_tokens: 0,
            total_dots: 100,
            static_dots: 0,
            dynamic_dots: 0,
            free_dots: 100,
            segments,
        };
    }

    let window = breakdown.context_window as u128;
    let denominator = window.max(used_sum);
    let free_tokens = denominator - used_sum;
    let free_tokens_u64 = u64::try_from(free_tokens).unwrap_or(u64::MAX);

    let mut all_tokens = [0u64; 9];
    all_tokens[..8].copy_from_slice(&tokens);
    all_tokens[8] = free_tokens_u64;

    // Exact integer largest-remainder: numerator = tokens * 100.
    let mut floors = [0usize; 9];
    let mut remainders = [0u128; 9];
    let mut floor_sum: u128 = 0;
    for (idx, &token) in all_tokens.iter().enumerate() {
        let numerator = (token as u128) * 100;
        let floor = numerator / denominator;
        let remainder = numerator % denominator;
        floors[idx] = usize::try_from(floor).unwrap_or(100);
        remainders[idx] = remainder;
        floor_sum += floor;
    }

    let mut remaining = 100u128.saturating_sub(floor_sum);
    let mut order: Vec<usize> = (0..9).collect();
    order.sort_by(|&a, &b| remainders[b].cmp(&remainders[a]).then_with(|| a.cmp(&b)));

    for idx in order {
        if remaining == 0 {
            break;
        }
        if all_tokens[idx] > 0 {
            floors[idx] = floors[idx].saturating_add(1);
            remaining -= 1;
        }
    }

    // The reference implementation parks any residual rounding crumbs in the
    // free segment.  This is normally unreachable because `remaining < 9`, but
    // it keeps the invariant unconditional even for pathological consumers.
    if remaining > 0 {
        floors[8] = floors[8].saturating_add(usize::try_from(remaining).unwrap_or(100));
    }

    let segments = build_segments(&tokens, &floors, free_tokens_u64);
    let total_dots: usize = segments.iter().map(|s| s.dots).sum();
    let static_dots: usize = segments
        .iter()
        .filter(|s| s.kind == ContextDotKind::Static)
        .map(|s| s.dots)
        .sum();
    let dynamic_dots: usize = segments
        .iter()
        .filter(|s| s.kind == ContextDotKind::Dynamic)
        .map(|s| s.dots)
        .sum();
    let free_dots: usize = segments
        .iter()
        .filter(|s| s.key == ContextDotKey::Free)
        .map(|s| s.dots)
        .sum();

    ContextDotAllocation {
        mode,
        window_tokens: breakdown.context_window,
        used_tokens: u64::try_from(used_sum).unwrap_or(u64::MAX),
        free_tokens: free_tokens_u64,
        segments,
        total_dots,
        static_dots,
        dynamic_dots,
        free_dots,
    }
}

fn build_segments(
    tokens: &[u64; 8],
    dots: &[usize; 9],
    free_tokens: u64,
) -> Vec<ContextDotSegment> {
    let mut out = Vec::with_capacity(9);
    for (idx, (key, label, color, kind)) in META.iter().enumerate() {
        out.push(ContextDotSegment {
            key: *key,
            label: (*label).to_string(),
            tokens: tokens[idx],
            dots: dots[idx],
            color: (*color).to_string(),
            kind: *kind,
        });
    }
    out.push(ContextDotSegment {
        key: ContextDotKey::Free,
        label: FREE_LABEL.to_string(),
        tokens: free_tokens,
        dots: dots[8],
        color: FREE_COLOR.to_string(),
        kind: ContextDotKind::Free,
    });
    out
}

/// Total dots in a segment slice, useful for invariant assertions in callers.
pub fn total_dots(segments: &[ContextDotSegment]) -> usize {
    segments.iter().map(|s| s.dots).sum()
}

/// Total dynamic dots (conversation history + tool results).
pub fn dynamic_dots(segments: &[ContextDotSegment]) -> usize {
    segments
        .iter()
        .filter(|s| s.kind == ContextDotKind::Dynamic)
        .map(|s| s.dots)
        .sum()
}

/// Total static dots (system prompt, studio context, schemas, skills, subagents).
pub fn static_dots(segments: &[ContextDotSegment]) -> usize {
    segments
        .iter()
        .filter(|s| s.kind == ContextDotKind::Static)
        .map(|s| s.dots)
        .sum()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn breakdown(window: u64, parts: [u64; 8]) -> ContextBreakdown {
        let [
            system_prompt,
            studio_guide,
            studio_state,
            tools_schema,
            skills_sop,
            subagents,
            chat_history,
            tool_results,
        ] = parts;
        ContextBreakdown {
            context_window: window,
            total_tokens: parts.iter().copied().fold(0u64, u64::saturating_add),
            system_prompt,
            studio_guide,
            studio_state,
            tools_schema,
            skills_sop,
            subagents,
            chat_history,
            tool_results,
        }
    }

    #[test]
    fn normal_window_always_sums_to_exactly_100_and_separates_static_dynamic() {
        let b = breakdown(
            200_000,
            [4_200, 3_100, 6_400, 9_800, 2_500, 1_500, 45_000, 12_000],
        );
        let allocation = allocate_context(&b);
        let segments = allocate_context_dots(&b);
        assert_eq!(allocation.total_dots, 100);
        assert_eq!(total_dots(&segments), 100);
        assert_eq!(
            allocation.static_dots + allocation.dynamic_dots + allocation.free_dots,
            100
        );
        assert_eq!(allocation.static_dots, static_dots(&segments));
        assert_eq!(allocation.dynamic_dots, dynamic_dots(&segments));
        assert_eq!(segments.len(), 9);
        assert_eq!(segments.last().unwrap().key, ContextDotKey::Free);
        assert_eq!(segments.last().unwrap().dots, allocation.free_dots);
        assert_eq!(allocation.mode, ContextWindowMode::Normal);
        assert_eq!(segments[0].kind, ContextDotKind::Static);
        assert_eq!(segments[6].kind, ContextDotKind::Dynamic);
    }

    #[test]
    fn zero_window_puts_all_100_dots_in_free_segment() {
        for usage in [0, 1000] {
            let b = breakdown(0, [0, 0, 0, 0, 0, 0, usage, 0]);
            let segments = allocate_context_dots(&b);
            assert_eq!(total_dots(&segments), 100);
            assert_eq!(segments.len(), 9);
            assert_eq!(segments.last().unwrap().key, ContextDotKey::Free);
            assert_eq!(segments.last().unwrap().dots, 100);
            assert_eq!(segments[..8].iter().map(|s| s.dots).sum::<usize>(), 0);
            assert_eq!(context_window_mode(&b), ContextWindowMode::ZeroWindow);
        }
    }

    #[test]
    fn tiny_window_and_tiny_usage_still_strictly_sum_to_100() {
        let tiny_window = breakdown(5, [1, 1, 1, 1, 1, 0, 0, 0]);
        let a = allocate_context(&tiny_window);
        assert_eq!(a.mode, ContextWindowMode::Tiny);
        assert_eq!(a.total_dots, 100);
        assert_eq!(total_dots(&a.segments), 100);

        let tiny_usage = breakdown(1_000_000, [1, 1, 1, 1, 1, 1, 1, 1]);
        let b = allocate_context(&tiny_usage);
        assert_eq!(b.mode, ContextWindowMode::Tiny);
        assert_eq!(b.total_dots, 100);
        assert_eq!(total_dots(&b.segments), 100);
    }

    #[test]
    fn overflow_usage_has_no_free_dots_and_sums_to_100() {
        let b = breakdown(
            10_000,
            [3_000, 1_000, 2_000, 2_000, 1_000, 1_000, 3_000, 2_000],
        );
        let allocation = allocate_context(&b);
        assert_eq!(allocation.mode, ContextWindowMode::Overflow);
        assert_eq!(allocation.total_dots, 100);
        assert_eq!(allocation.free_dots, 0);
        assert_eq!(allocation.segments.last().unwrap().dots, 0);
        assert_eq!(total_dots(&allocation.segments), 100);
    }

    #[test]
    fn empty_usage_with_a_real_window_still_sums_to_100() {
        let b = breakdown(200_000, [0, 0, 0, 0, 0, 0, 0, 0]);
        let segments = allocate_context_dots(&b);
        assert_eq!(total_dots(&segments), 100);
        assert_eq!(segments.last().unwrap().dots, 100);
    }

    #[test]
    fn extreme_u64_max_overflow_preserves_100_dot_invariant_and_helper_sums() {
        let b = breakdown(
            200_000,
            [
                u64::MAX / 2,
                u64::MAX / 2,
                u64::MAX / 2,
                0,
                0,
                0,
                u64::MAX / 2,
                0,
            ],
        );
        let allocation = allocate_context(&b);
        assert_eq!(allocation.mode, ContextWindowMode::Overflow);
        assert_eq!(allocation.total_dots, 100);
        assert_eq!(total_dots(&allocation.segments), 100);
        assert_eq!(allocation.free_dots, 0);
        assert_eq!(
            allocation.static_dots + allocation.dynamic_dots + allocation.free_dots,
            100
        );
        assert_eq!(b.used_tokens(), u64::MAX);
        assert_eq!(b.static_tokens(), u64::MAX);
        assert_eq!(b.dynamic_tokens(), u64::MAX / 2);
    }
}
