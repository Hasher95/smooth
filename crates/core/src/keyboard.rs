//! The languages of the keyboard: what each is called in two letters, and which one comes next.

/// One the user can choose, as Windows lists them.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Layout {
    /// The lower half says the language, the upper half which keyboard.
    pub id: isize,
    /// `en`, and `GB`.
    pub language: String,
    pub region: String,
    /// The language in words, also with what tells this one from others of the same language.
    pub name: String,
    /// What the bar shows; see `label`.
    pub short: String,
}

/// Give each a short label. The language says it all until there are two of one language. Then their regions do, `US` and
/// `UK`, or a small number where these are the same.
pub fn label(all: &mut [Layout]) {
    let base = |l: &Layout| l.language.to_uppercase();
    let region = |l: &Layout| if l.region == "GB" { "UK".to_string() } else { l.region.clone() };
    // Only languages with several keyboards can claim a region as their label.
    let repeated: Vec<_> = all.iter().filter(|l| all.iter().filter(|o| o.language == l.language).nth(1).is_some()).collect();
    let labels: Vec<String> = all
        .iter()
        .enumerate()
        .map(|(i, l)| {
            let same: Vec<usize> = (0..all.len()).filter(|k| base(&all[*k]) == base(l)).collect();
            if same.len() == 1 {
                return base(l);
            }
            // `CA` is Canada, but next to Catalan it would be anybody's guess.
            let clear = |k: &usize| {
                let r = region(&all[*k]);
                !r.is_empty() && repeated.iter().filter(|o| region(o) == r).count() == 1 && !all.iter().any(|o| base(o) == r && base(o) != base(l))
            };
            match same.iter().position(|k| *k == i) {
                _ if same.iter().all(clear) => region(l),
                Some(n) if n > 0 => base(l) + &(n + 1).to_string().bytes().map(|b| ['⁰', '¹', '²', '³', '⁴', '⁵', '⁶', '⁷', '⁸', '⁹'][(b - b'0') as usize]).collect::<String>(),
                _ => base(l),
            }
        })
        .collect();
    for (l, short) in all.iter_mut().zip(labels) {
        l.short = short;
    }
}

/// Japanese, Chinese and Korean are written with an input method, which also has a way of writing Latin letters.
pub fn writes_two_ways(id: isize) -> bool {
    matches!(id & 0x3FF, 0x04 | 0x11 | 0x12)
}
/// The sign for what an input method writes now, from what it tells: whether it is on, and the bits of its mode.
pub fn sign(id: isize, on: bool, mode: u32) -> Option<&'static str> {
    let (own, katakana) = (on && mode & 1 != 0, mode & 2 != 0);
    Some(match id & 0x3FF {
        0x04 if own => "中",
        0x04 => "英",
        0x11 if own && katakana => "ア",
        0x11 if own => "あ",
        0x12 if own => "가",
        0x11 | 0x12 => "A",
        _ => return None,
    })
}

/// The one `by` places further, round and round. One that is not in the list counts as the first.
pub fn next(ids: &[isize], now: isize, by: i32) -> Option<isize> {
    let at = ids.iter().position(|i| *i == now).unwrap_or(0) as i32;
    let to = (at + by).rem_euclid(ids.len().max(1) as i32) as usize;
    ids.get(to).copied().filter(|i| *i != now)
}

#[cfg(test)]
mod tests {
    use super::*;
    fn labels(all: &[(&str, &str)]) -> Vec<String> {
        let mut v: Vec<Layout> = all.iter().map(|(l, r)| Layout { language: l.to_string(), region: r.to_string(), ..Default::default() }).collect();
        label(&mut v);
        v.into_iter().map(|l| l.short).collect()
    }
    #[test]
    fn two_keyboards_never_share_a_label() {
        assert_eq!(labels(&[("pl", "PL"), ("en", "US")]), ["PL", "EN"]);
        assert_eq!(labels(&[("en", "US"), ("de", "DE"), ("en", "GB")]), ["US", "DE", "UK"]);
        assert_eq!(labels(&[("en", "US"), ("en", "US"), ("en", "GB")]), ["EN", "EN²", "EN³"], "a region that says nothing");
        assert_eq!(labels(&[("fr", "FR"), ("ca", "ES"), ("fr", "CA")]), ["FR", "CA", "FR²"], "not two languages under one name");
        assert_eq!(labels(&[("sr", ""), ("sr", "RS")]), ["SR", "SR²"]);
        assert_eq!(labels(&[("fil", "PH")]), ["FIL"]);
    }
    #[test]
    fn languages_sharing_a_region_stay_distinct() {
        assert_eq!(labels(&[("en", "US"), ("en", "CA"), ("fr", "FR"), ("fr", "CA")]), ["EN", "EN²", "FR", "FR²"]);
        assert_eq!(labels(&[("fa", "IR"), ("en", "US")]), ["FA", "EN"]);
        assert_eq!(labels(&[("fr", "CA"), ("en", "US"), ("en", "CA")]), ["FR", "US", "CA"]);
        assert_eq!(labels(&[("en", "US"), ("en", "CA"), ("fr", "CA"), ("fr", "FR"), ("de", "DE"), ("de", "AT")]), ["EN", "EN²", "FR", "FR²", "DE", "AT"]);
    }
    #[test]
    fn more_than_ten_keyboards_of_one_language_stay_distinct() {
        let names = labels(&[("en", "US"); 11]);
        assert_eq!(&names[8..], ["EN⁹", "EN¹⁰", "EN¹¹"]);
    }
    #[test]
    fn what_an_input_method_writes() {
        let (zh, ja, ko, pl) = (0x0804_0804, 0x0411_0411, 0x0412_0412, 0x0415_0415);
        assert_eq!([sign(zh, true, 1), sign(zh, true, 0), sign(zh, false, 1)], [Some("中"), Some("英"), Some("英")]);
        assert_eq!([sign(ja, true, 9), sign(ja, true, 11), sign(ja, false, 9)], [Some("あ"), Some("ア"), Some("A")]);
        assert_eq!([sign(ko, true, 1), sign(ko, true, 0), sign(pl, true, 1)], [Some("가"), Some("A"), None]);
        // Taiwan and Hong Kong write Chinese too. The numbers of keyboards are negative now and then.
        assert!(writes_two_ways(0x0404_0404) && writes_two_ways(0xE020_0411u32 as i32 as isize) && !writes_two_ways(pl));
    }
    #[test]
    fn round_the_list_and_back() {
        let all = [10, 20, 30];
        assert_eq!((next(&all, 30, 1), next(&all, 10, -1), next(&all, 20, 1)), (Some(10), Some(30), Some(30)));
        assert_eq!((next(&all, 99, 1), next(&[10], 10, 1), next(&[], 10, 1)), (Some(20), None, None));
    }
}
