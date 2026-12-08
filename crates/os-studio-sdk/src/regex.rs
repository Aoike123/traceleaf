//! Pre-compiled NFA regular expression engine for JSON Schema `pattern` validation.

use std::collections::HashSet;
use std::sync::Arc;

use crate::StudioError;

#[derive(Clone, Debug)]
enum CharMatcher {
    AnyNonNewline,
    Literal(char),
    Digit,
    NotDigit,
    Word,
    NotWord,
    Space,
    NotSpace,
    Class {
        negated: bool,
        ranges: Vec<(char, char)>,
        nested: Vec<CharMatcher>,
    },
}

impl CharMatcher {
    fn matches(&self, ch: char) -> bool {
        match self {
            Self::AnyNonNewline => ch != '\n',
            Self::Literal(c) => ch == *c,
            Self::Digit => ch.is_ascii_digit(),
            Self::NotDigit => !ch.is_ascii_digit(),
            Self::Word => ch.is_ascii_alphanumeric() || ch == '_',
            Self::NotWord => !(ch.is_ascii_alphanumeric() || ch == '_'),
            Self::Space => ch.is_whitespace(),
            Self::NotSpace => !ch.is_whitespace(),
            Self::Class {
                negated,
                ranges,
                nested,
            } => {
                let hit = ranges.iter().any(|&(lo, hi)| ch >= lo && ch <= hi)
                    || nested.iter().any(|m| m.matches(ch));
                if *negated { !hit } else { hit }
            }
        }
    }
}

#[derive(Clone, Debug)]
enum NfaState {
    Match,
    Char(CharMatcher, usize),
    Jump(usize),
    Split(usize, usize),
    AnchorStart(usize),
    AnchorEnd(usize),
}

/// Pre-compiled NFA matcher for a JSON Schema `pattern`.
#[derive(Clone, Debug)]
pub(crate) struct Nfa {
    states: Vec<NfaState>,
    start: usize,
}

#[derive(Clone, Debug)]
enum Ast {
    Empty,
    AnchorStart,
    AnchorEnd,
    Matcher(CharMatcher),
    Seq(Vec<Ast>),
    Alt(Vec<Ast>),
    Repeat {
        inner: Box<Ast>,
        min: usize,
        max: Option<usize>,
    },
}

fn is_supported_punctuation_escape(ch: char) -> bool {
    matches!(
        ch,
        '\\' | '^'
            | '$'
            | '.'
            | '|'
            | '?'
            | '*'
            | '+'
            | '('
            | ')'
            | '['
            | ']'
            | '{'
            | '}'
            | '/'
            | '-'
    )
}

struct PatternParser<'a> {
    chars: Vec<char>,
    pos: usize,
    raw: &'a str,
}

impl<'a> PatternParser<'a> {
    fn new(raw: &'a str) -> Self {
        Self {
            chars: raw.chars().collect(),
            pos: 0,
            raw,
        }
    }

    fn err(&self, msg: &str) -> StudioError {
        StudioError::Validation(format!("invalid schema pattern `{}`: {msg}", self.raw))
    }

    fn peek(&self) -> Option<char> {
        self.chars.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let ch = self.chars.get(self.pos).copied()?;
        self.pos += 1;
        Some(ch)
    }

    fn parse(&mut self) -> Result<Ast, StudioError> {
        let ast = self.parse_alt()?;
        if let Some(ch) = self.peek() {
            return Err(self.err(&format!("unexpected `{ch}`")));
        }
        Ok(ast)
    }

    fn parse_alt(&mut self) -> Result<Ast, StudioError> {
        let mut branches = vec![self.parse_seq()?];
        while self.peek() == Some('|') {
            self.pos += 1;
            branches.push(self.parse_seq()?);
        }
        if branches.len() == 1 {
            Ok(branches.pop().expect("non-empty branches"))
        } else {
            Ok(Ast::Alt(branches))
        }
    }

    fn parse_seq(&mut self) -> Result<Ast, StudioError> {
        let mut items = Vec::new();
        while let Some(ch) = self.peek() {
            if ch == ')' || ch == '|' {
                break;
            }
            let atom = self.parse_atom()?;
            let repeated = self.parse_quantifier(atom)?;
            items.push(repeated);
        }
        if items.is_empty() {
            Ok(Ast::Empty)
        } else if items.len() == 1 {
            Ok(items.pop().expect("non-empty seq"))
        } else {
            Ok(Ast::Seq(items))
        }
    }

    fn parse_atom(&mut self) -> Result<Ast, StudioError> {
        let Some(ch) = self.next() else {
            return Err(self.err("unexpected end of pattern"));
        };
        match ch {
            '^' => Ok(Ast::AnchorStart),
            '$' => Ok(Ast::AnchorEnd),
            '.' => Ok(Ast::Matcher(CharMatcher::AnyNonNewline)),
            '(' => {
                if self.peek() == Some('?') {
                    self.pos += 1;
                    if self.next() != Some(':') {
                        return Err(self.err("unsupported group prefix"));
                    }
                }
                let inner = self.parse_alt()?;
                if self.next() != Some(')') {
                    return Err(self.err("unclosed group `(`"));
                }
                Ok(inner)
            }
            '[' => self.parse_class(),
            '\\' => self.parse_escape(),
            '*' | '+' | '?' | '{' => Err(self.err(&format!("dangling quantifier `{ch}`"))),
            other => Ok(Ast::Matcher(CharMatcher::Literal(other))),
        }
    }

    fn parse_escape(&mut self) -> Result<Ast, StudioError> {
        let Some(ch) = self.next() else {
            return Err(self.err("trailing backslash"));
        };
        let matcher = match ch {
            'd' => CharMatcher::Digit,
            'D' => CharMatcher::NotDigit,
            'w' => CharMatcher::Word,
            'W' => CharMatcher::NotWord,
            's' => CharMatcher::Space,
            'S' => CharMatcher::NotSpace,
            'n' => CharMatcher::Literal('\n'),
            'r' => CharMatcher::Literal('\r'),
            't' => CharMatcher::Literal('\t'),
            other if is_supported_punctuation_escape(other) => CharMatcher::Literal(other),
            other => return Err(self.err(&format!("unsupported regex escape `\\{other}`"))),
        };
        Ok(Ast::Matcher(matcher))
    }

    fn parse_class(&mut self) -> Result<Ast, StudioError> {
        let negated = if self.peek() == Some('^') {
            self.pos += 1;
            true
        } else {
            false
        };
        let mut ranges = Vec::new();
        let mut nested = Vec::new();
        let mut first = true;
        loop {
            let Some(ch) = self.next() else {
                return Err(self.err("unclosed character class `[`"));
            };
            if ch == ']' && !first {
                break;
            }
            first = false;
            if ch == '\\' {
                let Some(esc) = self.next() else {
                    return Err(self.err("trailing backslash in character class"));
                };
                match esc {
                    'd' => nested.push(CharMatcher::Digit),
                    'D' => nested.push(CharMatcher::NotDigit),
                    'w' => nested.push(CharMatcher::Word),
                    'W' => nested.push(CharMatcher::NotWord),
                    's' => nested.push(CharMatcher::Space),
                    'S' => nested.push(CharMatcher::NotSpace),
                    'n' => ranges.push(('\n', '\n')),
                    'r' => ranges.push(('\r', '\r')),
                    't' => ranges.push(('\t', '\t')),
                    other if is_supported_punctuation_escape(other) => {
                        ranges.push((other, other));
                    }
                    other => {
                        return Err(
                            self.err(&format!("unsupported character class escape `\\{other}`"))
                        );
                    }
                }
                continue;
            }
            if self.peek() == Some('-') && self.chars.get(self.pos + 1).is_some_and(|&c| c != ']') {
                self.pos += 1;
                let end = match self.next() {
                    Some('\\') => match self.next() {
                        Some('n') => '\n',
                        Some('r') => '\r',
                        Some('t') => '\t',
                        Some(other) if is_supported_punctuation_escape(other) => other,
                        Some(other) => {
                            return Err(self
                                .err(&format!("unsupported character range escape `\\{other}`")));
                        }
                        None => return Err(self.err("trailing backslash in character range")),
                    },
                    Some(c) => c,
                    None => return Err(self.err("unclosed character range")),
                };
                if ch > end {
                    return Err(self.err("out-of-order character range"));
                }
                ranges.push((ch, end));
            } else {
                ranges.push((ch, ch));
            }
        }
        Ok(Ast::Matcher(CharMatcher::Class {
            negated,
            ranges,
            nested,
        }))
    }

    fn parse_quantifier(&mut self, atom: Ast) -> Result<Ast, StudioError> {
        let Some(q) = self.peek() else {
            return Ok(atom);
        };
        let (min, max) = match q {
            '*' => {
                self.pos += 1;
                (0, None)
            }
            '+' => {
                self.pos += 1;
                (1, None)
            }
            '?' => {
                self.pos += 1;
                (0, Some(1))
            }
            '{' => {
                self.pos += 1;
                let min = self.parse_digits()?;
                let max = match self.next() {
                    Some('}') => Some(min),
                    Some(',') => {
                        if self.peek() == Some('}') {
                            self.pos += 1;
                            None
                        } else {
                            let max_val = self.parse_digits()?;
                            if self.next() != Some('}') {
                                return Err(self.err("unclosed `{m,n}` quantifier"));
                            }
                            if max_val < min {
                                return Err(self.err("invalid `{m,n}` quantifier range"));
                            }
                            Some(max_val)
                        }
                    }
                    _ => return Err(self.err("malformed `{...}` quantifier")),
                };
                if min > 1_024 || max.is_some_and(|m| m > 1_024) {
                    return Err(self.err("quantifier repetition count exceeds limit (1024)"));
                }
                (min, max)
            }
            _ => return Ok(atom),
        };
        if matches!(atom, Ast::AnchorStart | Ast::AnchorEnd) {
            return Err(self.err("cannot quantify anchor"));
        }
        // Consume optional lazy modifier (`*?`, `+?`, `??`, `{m,n}?`); NFA only checks existence.
        if self.peek() == Some('?') {
            self.pos += 1;
        }
        Ok(Ast::Repeat {
            inner: Box::new(atom),
            min,
            max,
        })
    }

    fn parse_digits(&mut self) -> Result<usize, StudioError> {
        let start = self.pos;
        while self.peek().is_some_and(|c| c.is_ascii_digit()) {
            self.pos += 1;
        }
        if self.pos == start {
            return Err(self.err("expected integer in `{...}` quantifier"));
        }
        let s: String = self.chars[start..self.pos].iter().collect();
        s.parse::<usize>()
            .map_err(|_| self.err("quantifier integer overflow"))
    }
}

struct NfaCompiler {
    states: Vec<NfaState>,
}

impl NfaCompiler {
    fn new() -> Self {
        Self { states: Vec::new() }
    }

    fn push(&mut self, state: NfaState) -> usize {
        let idx = self.states.len();
        self.states.push(state);
        idx
    }

    fn compile_into(&mut self, ast: &Ast, next: usize) -> usize {
        match ast {
            Ast::Empty => next,
            Ast::AnchorStart => self.push(NfaState::AnchorStart(next)),
            Ast::AnchorEnd => self.push(NfaState::AnchorEnd(next)),
            Ast::Matcher(m) => self.push(NfaState::Char(m.clone(), next)),
            Ast::Seq(items) => {
                let mut target = next;
                for item in items.iter().rev() {
                    target = self.compile_into(item, target);
                }
                target
            }
            Ast::Alt(branches) => {
                let mut current = self.compile_into(branches.last().expect("non-empty alt"), next);
                for branch in branches[..branches.len() - 1].iter().rev() {
                    let b = self.compile_into(branch, next);
                    current = self.push(NfaState::Split(b, current));
                }
                current
            }
            Ast::Repeat { inner, min, max } => {
                let mut target = match max {
                    None => {
                        let split = self.push(NfaState::Jump(0));
                        let body = self.compile_into(inner, split);
                        self.states[split] = NfaState::Split(body, next);
                        split
                    }
                    Some(max_count) => {
                        let mut tail = next;
                        let optional = max_count.saturating_sub(*min);
                        for _ in 0..optional {
                            let body = self.compile_into(inner, tail);
                            tail = self.push(NfaState::Split(body, tail));
                        }
                        tail
                    }
                };
                for _ in 0..*min {
                    target = self.compile_into(inner, target);
                }
                target
            }
        }
    }
}

pub(crate) fn compile_pattern(raw: &str) -> Result<Arc<Nfa>, StudioError> {
    let ast = PatternParser::new(raw).parse()?;
    let mut compiler = NfaCompiler::new();
    let match_state = compiler.push(NfaState::Match);
    let start = compiler.compile_into(&ast, match_state);
    Ok(Arc::new(Nfa {
        states: compiler.states,
        start,
    }))
}

impl Nfa {
    fn eps_closure(&self, seeds: &[usize], pos: usize, len: usize) -> Vec<usize> {
        let mut visited = HashSet::new();
        let mut stack = Vec::new();
        let mut out = Vec::new();
        for &s in seeds {
            if visited.insert(s) {
                stack.push(s);
            }
        }
        while let Some(idx) = stack.pop() {
            match &self.states[idx] {
                NfaState::Jump(next) => {
                    if visited.insert(*next) {
                        stack.push(*next);
                    }
                }
                NfaState::Split(a, b) => {
                    if visited.insert(*a) {
                        stack.push(*a);
                    }
                    if visited.insert(*b) {
                        stack.push(*b);
                    }
                }
                NfaState::AnchorStart(next) => {
                    if pos == 0 && visited.insert(*next) {
                        stack.push(*next);
                    }
                }
                NfaState::AnchorEnd(next) => {
                    if pos == len && visited.insert(*next) {
                        stack.push(*next);
                    }
                }
                NfaState::Match | NfaState::Char(_, _) => {
                    out.push(idx);
                }
            }
        }
        out
    }

    pub(crate) fn is_match(&self, input: &str) -> bool {
        let chars: Vec<char> = input.chars().collect();
        let len = chars.len();
        for start_pos in 0..=len {
            let mut active = self.eps_closure(&[self.start], start_pos, len);
            if active
                .iter()
                .any(|&idx| matches!(self.states[idx], NfaState::Match))
            {
                return true;
            }
            for (pos, &ch) in chars.iter().enumerate().skip(start_pos) {
                if active.is_empty() {
                    break;
                }
                let mut next_seeds = Vec::new();
                for &idx in &active {
                    if let NfaState::Char(matcher, next) = &self.states[idx]
                        && matcher.matches(ch)
                    {
                        next_seeds.push(*next);
                    }
                }
                active = self.eps_closure(&next_seeds, pos + 1, len);
                if active
                    .iter()
                    .any(|&idx| matches!(self.states[idx], NfaState::Match))
                {
                    return true;
                }
            }
        }
        false
    }
}
