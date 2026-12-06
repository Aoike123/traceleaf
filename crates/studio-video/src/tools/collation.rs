//! Filename ordering for JS localeCompare. The UTF-8 byte order used by Rust's
//! str::cmp is different even for ASCII punctuation and case. The checked-in UCA
//! tables (Unicode 15 / CLDR 42) keep the runtime independent of Node and ICU.

use std::collections::HashMap;
use std::sync::OnceLock;

struct Reader<'a>(&'a [u8]);
impl<'a> Reader<'a> {
    fn byte(&mut self) -> u8 {
        let (first, tail) = self.0.split_first().unwrap();
        self.0 = tail;
        *first
    }
    fn var(&mut self) -> u64 {
        let mut value = 0;
        for shift in (0..64).step_by(7) {
            let b = self.byte();
            value |= u64::from(b & 127) << shift;
            if b < 128 {
                return value;
            }
        }
        unreachable!("invalid bundled collation table")
    }
    fn signed(&mut self) -> i64 {
        let n = self.var();
        (n >> 1) as i64 ^ -((n & 1) as i64)
    }
    fn blob(&mut self) -> &'a [u8] {
        let n = self.var() as usize;
        let (b, tail) = self.0.split_at(n);
        self.0 = tail;
        b
    }
    fn string(&mut self) -> &'a str {
        std::str::from_utf8(self.blob()).unwrap()
    }
}

struct Range {
    first: u32,
    last: u32,
    weights: Vec<(u32, i64)>,
}
struct Table(Vec<Range>);
impl Table {
    fn read(r: &mut Reader<'_>) -> Self {
        let mut ranges = Vec::new();
        let (mut start, mut previous) = (0, Vec::<u32>::new());
        for _ in 0..r.var() {
            let first = start + r.var() as u32;
            let n = r.var() as u32;
            let last = first + n - 1;
            let mut weights: Vec<_> = (0..r.var() as usize)
                .map(|i| {
                    let base = i64::from(previous.get(i).copied().unwrap_or(0));
                    ((base + r.signed()) as u32, 0)
                })
                .collect();
            if n > 1 {
                for w in &mut weights {
                    w.1 = r.signed();
                }
            }
            previous = weights
                .iter()
                .map(|(w, d)| (i64::from(*w) + i64::from(n - 1) * d) as u32)
                .collect();
            ranges.push(Range {
                first,
                last,
                weights,
            });
            start = last + 1;
        }
        Self(ranges)
    }
    fn get(&self, cp: u32) -> Option<impl Iterator<Item = u32> + '_> {
        let row = self.0.get(self.0.partition_point(|r| r.last < cp))?;
        if row.first > cp {
            return None;
        }
        let offset = i64::from(cp - row.first);
        Some(
            row.weights
                .iter()
                .map(move |(base, delta)| (i64::from(*base) + offset * delta) as u32),
        )
    }
}

type Contraction = (Vec<char>, Vec<u32>);

struct Layer {
    singles: Table,
    contractions: HashMap<char, Vec<Contraction>>,
    reorder: Vec<(u32, i32)>,
    backwards: bool,
    upper_first: bool,
    variable_top: u32,
}
impl Layer {
    fn read(data: &[u8]) -> Self {
        let mut r = Reader(data);
        let singles = Table::read(&mut r);
        let mut contractions: HashMap<_, Vec<_>> = HashMap::new();
        for _ in 0..r.var() {
            let chars: Vec<_> = r.string().chars().collect();
            let weights: Vec<_> = (0..r.var()).map(|_| r.var() as u32).collect();
            contractions
                .entry(chars[0])
                .or_default()
                .push((chars, weights));
        }
        let reorder = (0..r.var())
            .map(|_| (r.var() as u32, r.signed() as i32))
            .collect();
        Self {
            singles,
            contractions,
            reorder,
            backwards: r.byte() != 0,
            upper_first: r.byte() != 0,
            variable_top: r.var() as u32,
        }
    }
    fn contraction(&self, chars: &[char]) -> Option<&Contraction> {
        self.contractions
            .get(&chars[0])?
            .iter()
            .filter(|(s, _)| chars.starts_with(s))
            .max_by_key(|(s, _)| s.len())
    }
}

struct Collator {
    decomposition: Table,
    combining: Table,
    root: Layer,
    local: Option<Layer>,
}
impl Collator {
    fn new(locale: &str) -> Self {
        let mut r = Reader(include_bytes!("collation/weights.bin"));
        let decomposition = Table::read(&mut r);
        let combining = Table::read(&mut r);
        let locales: HashMap<_, _> = (0..r.var())
            .map(|_| (r.string(), r.var() as usize))
            .collect();
        let layers: Vec<_> = (0..r.var()).map(|_| r.blob()).collect();
        let normalized = locale
            .split(['.', '@'])
            .next()
            .unwrap_or("")
            .replace('_', "-")
            .to_ascii_lowercase();
        let mut tag = normalized.as_str();
        if matches!(tag, "zh-tw" | "zh-hk" | "zh-mo") {
            tag = "zh-hant";
        }
        let idx = loop {
            if let Some(&idx) = locales.get(tag) {
                break idx;
            }
            if let Some((parent, _)) = tag.rsplit_once('-') {
                tag = parent;
            } else {
                break 0;
            }
        };
        Self {
            decomposition,
            combining,
            root: Layer::read(layers[0]),
            local: (idx != 0).then(|| Layer::read(layers[idx])),
        }
    }

    fn nfd(&self, s: &str) -> Vec<char> {
        let mut chars = Vec::new();
        let mut classes = Vec::new();
        let mut insert = |c: char| {
            let class = self
                .combining
                .get(c as u32)
                .and_then(|mut v| v.next())
                .unwrap_or(0);
            chars.push(c);
            classes.push(class);
            if class != 0 {
                let mut i = chars.len() - 1;
                while i > 0 && classes[i - 1] > class {
                    chars.swap(i, i - 1);
                    classes.swap(i, i - 1);
                    i -= 1;
                }
            }
        };
        for c in s.chars() {
            let cp = c as u32;
            if (0xac00..=0xd7a3).contains(&cp) {
                let syl = cp - 0xac00;
                insert(char::from_u32(0x1100 + syl / 588).unwrap());
                insert(char::from_u32(0x1161 + syl % 588 / 28).unwrap());
                if !syl.is_multiple_of(28) {
                    insert(char::from_u32(0x11a7 + syl % 28).unwrap());
                }
            } else if let Some(decomp) = self.decomposition.get(cp) {
                for ch in decomp {
                    insert(char::from_u32(ch).unwrap());
                }
            } else {
                insert(c);
            }
        }
        chars
    }

    fn key(&self, name: &str) -> (Vec<u32>, Vec<u16>, Vec<u16>) {
        let normalized = self.nfd(name);
        let mut chars = normalized.as_slice();
        let layer = self.local.as_ref().unwrap_or(&self.root);
        let mut elements = Vec::new();
        while let Some(c) = chars.first() {
            let root_match = self.root.contraction(chars);
            let local_match = self.local.as_ref().and_then(|l| l.contraction(chars));
            if let Some((seq, ce)) = root_match
                .into_iter()
                .chain(local_match)
                .max_by_key(|(s, _)| s.len())
            {
                elements.extend_from_slice(ce);
                chars = &chars[seq.len()..];
            } else {
                let cp = *c as u32;
                if let Some(weights) = layer.singles.get(cp).or_else(|| self.root.singles.get(cp)) {
                    elements.extend(weights);
                } else {
                    // Unassigned and private-use scalars collate after ordinary script primaries.
                    elements.extend([0xfe000505 | (cp & 0xff0000), ((cp & 0xffff) << 16) | 0xc0]);
                }
                chars = &chars[1..];
            }
        }
        let (mut primary, mut secondary, mut tertiary) = (Vec::new(), Vec::new(), Vec::new());
        let mut iter = elements.into_iter().peekable();
        let mut shifted = false;
        while let Some(ce) = iter.next() {
            let mut p = ce & 0xffff0000;
            let mut s = (ce & 0xff00) as u16;
            let mut t = ((ce & 0xff) << 8) as u16;
            if let Some(next) = iter.next_if(|n| n & 0xc0 == 0xc0) {
                p |= next >> 16;
                s |= ((next >> 8) & 0xff) as u16;
                t |= (next & 0x3f) as u16;
            }
            if p != 0 {
                shifted = p <= layer.variable_top;
                if shifted {
                    continue;
                }
                let idx = layer
                    .reorder
                    .partition_point(|(prefix, _)| *prefix <= p >> 16);
                if idx != 0 {
                    p = p.wrapping_add((layer.reorder[idx - 1].1 as u32) << 24);
                }
                primary.push(p);
            }
            if shifted {
                continue;
            }
            if s != 0 {
                secondary.push(s);
            }
            if t != 0 {
                if layer.upper_first && s != 0 {
                    t ^= 0xc000;
                }
                tertiary.push(t);
            }
        }
        if layer.backwards {
            secondary.reverse();
        }
        (primary, secondary, tertiary)
    }
}

fn default_locale() -> String {
    #[cfg(windows)]
    {
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn GetUserDefaultLocaleName(name: *mut u16, count: i32) -> i32;
        }
        let mut buf = [0u16; 85];
        // Win32 fills at most count UTF-16 code units, including its trailing NUL.
        let n = unsafe { GetUserDefaultLocaleName(buf.as_mut_ptr(), buf.len() as i32) };
        if n > 1 {
            return String::from_utf16_lossy(&buf[..n as usize - 1]);
        }
    }
    ["LC_ALL", "LC_COLLATE", "LANG"]
        .iter()
        .find_map(|k| std::env::var(k).ok().filter(|v| !v.is_empty()))
        .unwrap_or_else(|| "en".into())
}

pub(super) fn sort_names(names: &mut [String]) {
    if names.len() < 2 {
        return;
    }
    static COLLATOR: OnceLock<Collator> = OnceLock::new();
    let collator = COLLATOR.get_or_init(|| Collator::new(&default_locale()));
    // libuv scandir supplies bytewise filename order before JS's stable locale sort.
    names.sort_unstable();
    names.sort_by_cached_key(|s| collator.key(s));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn worker_locale_compare_vectors() {
        let names = "zinc Zoo z A a a-1 a_1 ab á ä ae e É e\u{301} ss ß 台灣 中 臺 天 之 一 🐈";
        for (locale, worker) in [
            (
                "en",
                "🐈 a A á ä a_1 a-1 ab ae e e\u{301} É ss ß z zinc Zoo 一 中 之 台灣 天 臺",
            ),
            (
                "zh-CN",
                "🐈 台灣 臺 天 一 之 中 á a A ä a_1 a-1 ab ae e\u{301} É e ss ß z zinc Zoo",
            ),
            (
                "zh-TW",
                "🐈 一 中 之 天 台灣 臺 á a A ä a_1 a-1 ab ae e\u{301} É e ss ß z zinc Zoo",
            ),
            (
                "sv",
                "🐈 a A á a_1 a-1 ab ae e e\u{301} É ss ß z zinc Zoo ä 一 中 之 台灣 天 臺",
            ),
        ] {
            let collator = Collator::new(locale);
            let mut actual: Vec<_> = names.split(' ').collect();
            actual.sort_by_cached_key(|s| collator.key(s));
            assert_eq!(actual.join(" "), worker, "{locale}");
        }
    }
}
