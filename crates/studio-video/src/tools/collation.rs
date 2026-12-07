//! Filename ordering for the worker's zh-CN Pinyin collation.

use icu_collator::{Collator, CollatorBorrowed};
use icu_locale_core::locale;
use std::sync::OnceLock;

pub(super) fn sort_names(names: &mut [String]) {
    if names.len() < 2 {
        return;
    }
    static COLLATOR: OnceLock<CollatorBorrowed<'static>> = OnceLock::new();
    let collator = COLLATOR.get_or_init(|| {
        Collator::try_new(locale!("zh-CN").into(), Default::default())
            .expect("compiled ICU4X data includes zh-CN collation")
    });
    // The worker's stable locale sort preserves libuv's bytewise order for ties.
    names.sort_unstable_by(|a, b| collator.compare(a, b).then_with(|| a.cmp(b)));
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
            let prefs = locale.parse::<icu_locale_core::Locale>().unwrap().into();
            let collator = Collator::try_new(prefs, Default::default()).unwrap();
            let mut actual: Vec<_> = names.split(' ').collect();
            actual.sort_by(|a, b| collator.compare(a, b));
            assert_eq!(actual.join(" "), worker, "{locale}");
        }
    }

    #[test]
    fn scanner_uses_pinyin_and_orders_equivalent_names_by_bytes() {
        let mut names = ["中", "é", "一", "e\u{301}", "阿"].map(String::from);
        sort_names(&mut names);
        assert_eq!(names, ["阿", "一", "中", "e\u{301}", "é"]);
    }
}
