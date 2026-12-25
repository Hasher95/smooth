//! English is the source language; the key is the English text itself.
use std::collections::HashMap;
use std::sync::atomic::{AtomicU8, Ordering};
use std::sync::OnceLock;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
#[repr(u8)]
pub enum Locale {
    #[default]
    En = 0,
    Pl = 1,
    Fr = 2,
}

static LOCALE: AtomicU8 = AtomicU8::new(0);

pub fn set_locale(l: Locale) {
    LOCALE.store(l as u8, Ordering::Relaxed);
}
pub fn locale() -> Locale {
    match LOCALE.load(Ordering::Relaxed) {
        1 => Locale::Pl,
        2 => Locale::Fr,
        _ => Locale::En,
    }
}
pub fn decimal_comma() -> bool {
    matches!(locale(), Locale::Pl | Locale::Fr)
}
pub fn code() -> &'static str {
    match locale() {
        Locale::En => "en",
        Locale::Pl => "pl",
        Locale::Fr => "fr",
    }
}

fn parse_table(src: &'static str) -> HashMap<&'static str, &'static str> {
    src.lines().filter_map(|l| l.split_once(" = ")).collect()
}
fn table_pl() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| parse_table(include_str!("pl.txt")))
}
fn table_fr() -> &'static HashMap<&'static str, &'static str> {
    static T: OnceLock<HashMap<&'static str, &'static str>> = OnceLock::new();
    T.get_or_init(|| parse_table(include_str!("fr.txt")))
}

pub fn tr(en: &'static str) -> &'static str {
    match locale() {
        Locale::En => en,
        Locale::Pl => table_pl().get(en).copied().unwrap_or(en),
        Locale::Fr => table_fr().get(en).copied().unwrap_or(en),
    }
}
pub fn known_in(l: Locale, en: &str) -> bool {
    match l {
        Locale::En => true,
        Locale::Pl => table_pl().contains_key(en),
        Locale::Fr => table_fr().contains_key(en),
    }
}
pub fn known(en: &str) -> bool {
    known_in(Locale::Pl, en) && known_in(Locale::Fr, en)
}

/// `n` of something, with Polish and French plural forms.
pub fn plural(n: u64, one: &str, many: &str, pl: [&str; 3], fr: [&str; 2]) -> String {
    let word = match locale() {
        Locale::Pl => match (n, n % 10, n % 100) {
            (1, ..) => pl[0],
            (_, 2..=4, t) if !(12..=14).contains(&t) => pl[1],
            _ => pl[2],
        },
        Locale::Fr => {
            if n <= 1 {
                fr[0]
            } else {
                fr[1]
            }
        }
        Locale::En => {
            if n == 1 {
                one
            } else {
                many
            }
        }
    };
    format!("{n} {word}")
}

const MONTHS: [&str; 12] = ["January", "February", "March", "April", "May", "June", "July", "August", "September", "October", "November", "December"];
const MONTHS_PL: [&str; 12] = ["stycznia", "lutego", "marca", "kwietnia", "maja", "czerwca", "lipca", "sierpnia", "września", "października", "listopada", "grudnia"];
const MONTHS_PL_NOM: [&str; 12] = ["Styczeń", "Luty", "Marzec", "Kwiecień", "Maj", "Czerwiec", "Lipiec", "Sierpień", "Wrzesień", "Październik", "Listopad", "Grudzień"];
const MONTHS_FR: [&str; 12] = ["janvier", "février", "mars", "avril", "mai", "juin", "juillet", "août", "septembre", "octobre", "novembre", "décembre"];
const MONTHS_FR_CAP: [&str; 12] = ["Janvier", "Février", "Mars", "Avril", "Mai", "Juin", "Juillet", "Août", "Septembre", "Octobre", "Novembre", "Décembre"];
const DAYS: [&str; 7] = ["Monday", "Tuesday", "Wednesday", "Thursday", "Friday", "Saturday", "Sunday"];
const DAYS_PL: [&str; 7] = ["poniedziałek", "wtorek", "środa", "czwartek", "piątek", "sobota", "niedziela"];
const DAYS_FR: [&str; 7] = ["lundi", "mardi", "mercredi", "jeudi", "vendredi", "samedi", "dimanche"];
const SHORT_PL: [&str; 7] = ["pon.", "wt.", "śr.", "czw.", "pt.", "sob.", "niedz."];
const SHORT_FR: [&str; 7] = ["lun.", "mar.", "mer.", "jeu.", "ven.", "sam.", "dim."];

pub fn weekday(w: usize) -> &'static str {
    match locale() {
        Locale::Pl => DAYS_PL[w % 7],
        Locale::Fr => DAYS_FR[w % 7],
        Locale::En => DAYS[w % 7],
    }
}
pub fn weekday_short(w: usize) -> &'static str {
    match locale() {
        Locale::Pl => SHORT_PL[w % 7],
        Locale::Fr => SHORT_FR[w % 7],
        Locale::En => &DAYS[w % 7][..3],
    }
}
pub fn month(m: u8) -> &'static str {
    let i = (m.max(1) as usize - 1) % 12;
    match locale() {
        Locale::Pl => MONTHS_PL_NOM[i],
        Locale::Fr => MONTHS_FR_CAP[i],
        Locale::En => MONTHS[i],
    }
}
/// Polish and French names of days are written small, but not at the beginning of a line.
pub fn capital(s: &str) -> String {
    let mut c = s.chars();
    c.next().map_or(String::new(), |f| f.to_uppercase().collect::<String>() + c.as_str())
}
/// `Thursday, December 24` / `czwartek, 24 grudnia` / `jeudi 24 décembre`.
pub fn long_date(d: crate::date::Date) -> String {
    let i = (d.m.max(1) as usize - 1) % 12;
    match locale() {
        Locale::Pl => format!("{}, {} {}", weekday(d.weekday()), d.d, MONTHS_PL[i]),
        Locale::Fr => format!("{} {} {}", weekday(d.weekday()), d.d, MONTHS_FR[i]),
        Locale::En => format!("{}, {} {}", weekday(d.weekday()), MONTHS[i], d.d),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn plurals_and_dates() {
        let p = ["plik", "pliki", "plików"];
        let fr = ["fichier", "fichiers"];
        let f = |n| plural(n, "file", "files", p, fr);
        set_locale(Locale::En);
        assert_eq!((f(0), f(1), f(2)), ("0 files".into(), "1 file".into(), "2 files".into()));
        assert_eq!(long_date(crate::date::Date::new(2026, 12, 24)), "Thursday, December 24");
        assert!(!decimal_comma());
        assert_eq!(code(), "en");

        set_locale(Locale::Pl);
        assert_eq!((0..7).map(|d| capital(weekday(d))).collect::<String>(), "PoniedziałekWtorekŚrodaCzwartekPiątekSobotaNiedziela");
        assert_eq!([f(1), f(3), f(5), f(12), f(22)], ["1 plik", "3 pliki", "5 plików", "12 plików", "22 pliki"].map(String::from));
        assert_eq!(long_date(crate::date::Date::new(2026, 12, 24)), "czwartek, 24 grudnia");
        assert!(decimal_comma());
        assert_eq!(code(), "pl");

        set_locale(Locale::Fr);
        assert_eq!((0..7).map(|d| capital(weekday(d))).collect::<String>(), "LundiMardiMercrediJeudiVendrediSamediDimanche");
        assert_eq!([f(0), f(1), f(2), f(5)], ["0 fichier", "1 fichier", "2 fichiers", "5 fichiers"].map(String::from));
        assert_eq!(long_date(crate::date::Date::new(2026, 12, 24)), "jeudi 24 décembre");
        assert_eq!(month(12), "Décembre");
        assert_eq!(weekday_short(3), "jeu.");
        assert!(decimal_comma());
        assert_eq!(code(), "fr");

        set_locale(Locale::En);
    }

    #[test]
    fn translation_tables_have_no_duplicates_or_malformed_lines() {
        for (name, src) in [("pl.txt", include_str!("pl.txt")), ("fr.txt", include_str!("fr.txt"))] {
            let mut seen = std::collections::HashSet::new();
            for (idx, line) in src.lines().enumerate() {
                assert!(!line.is_empty(), "{name}: empty line at {}", idx + 1);
                let Some((k, v)) = line.split_once(" = ") else {
                    panic!("{name}: malformed line {}: {line:?}", idx + 1);
                };
                assert!(!k.is_empty() && !v.is_empty(), "{name}: empty key/value at {}: {line:?}", idx + 1);
                assert!(seen.insert(k), "{name}: duplicate key {k:?} at {}", idx + 1);
            }
        }
    }
}
