//! What must not lie around in a list of copied things: access keys, tokens, private keys. Only what is unmistakable;
//! a missing entry in the list annoys more than one that nobody looks at.

/// How a key begins, and how long it is at least. Services give theirs a beginning of their own so that they can be found.
const KEYS: [(&str, usize); 24] = [
    ("ghp_", 40),
    ("gho_", 40),
    ("ghu_", 40),
    ("ghs_", 40),
    ("ghr_", 40),
    ("github_pat_", 50),
    ("glpat-", 26),
    ("sk_live_", 24),
    ("sk_test_", 24),
    ("rk_live_", 24),
    ("rk_test_", 24),
    ("whsec_", 32),
    ("sk-", 32),
    ("xoxa-", 24),
    ("xoxb-", 24),
    ("xoxp-", 24),
    ("xoxr-", 24),
    ("xoxs-", 24),
    ("xapp-", 24),
    ("hf_", 30),
    ("npm_", 36),
    ("pypi-", 50),
    ("AIza", 39),
    ("AGE-SECRET-KEY-1", 60),
];
/// The last words of a name that is given to a secret.
const NAMES: [&str; 14] =
    ["password", "passwd", "passphrase", "secret", "secretkey", "apikey", "accesskey", "privatekey", "accesskeyid", "accesstoken", "authtoken", "refreshtoken", "apitoken", "bottoken"];

/// Is this text a secret, or is there one in it?
pub fn looks_secret(text: &str) -> bool {
    let head = text.char_indices().nth(20_000).map_or(text, |(i, _)| &text[..i]).trim();
    // An address may have something of the kind in it, and is still an address.
    let words = head.split_whitespace().filter(|w| !w.contains("://"));
    private_key(head) || words.flat_map(|w| w.split(|c: char| !(c.is_ascii_alphanumeric() || "-_.".contains(c)))).any(key) || bearer(head) || given(head)
}

/// The beginning of a private key, with something behind it.
fn private_key(t: &str) -> bool {
    let Some((_, t)) = t.split_once("-----BEGIN ") else { return false };
    t.split_once("PRIVATE KEY").is_some_and(|(kind, rest)| kind.len() < 24 && rest.chars().filter(char::is_ascii_alphanumeric).nth(63).is_some())
}

/// Letters with digits among them, and not the same few over and over, as in an example.
fn mixed(s: &str, digits: usize) -> bool {
    let mut seen = [false; 128];
    s.bytes().filter(u8::is_ascii).for_each(|b| seen[b as usize] = true);
    s.bytes().filter(u8::is_ascii_digit).count() >= digits && s.bytes().any(|b| b.is_ascii_alphabetic()) && seen.iter().filter(|s| **s).count() >= 6
}

fn key(w: &str) -> bool {
    let w = w.trim_end_matches('.');
    // Something else also begins with these: names of styles in web pages.
    let known = |(start, least): &(&str, usize)| w.len() >= *least && w.strip_prefix(start).is_some_and(|rest| mixed(rest, if *start == "sk-" { 3 } else { 1 }));
    let cloud = w.len() == 20 && (w.starts_with("AKIA") || w.starts_with("ASIA")) && w.bytes().all(|b| b.is_ascii_uppercase() || b.is_ascii_digit());
    // Two parts in base64 that begin with `{"`, and a signature.
    let signed = w.len() >= 60 && w.starts_with("eyJ") && w.split('.').count() == 3 && w.split('.').nth(1).is_some_and(|p| p.starts_with("eyJ"));
    KEYS.iter().any(known) || cloud || signed
}

/// What a program sends along to be let in.
fn bearer(t: &str) -> bool {
    let word = |i: usize| t[i + 7..].split(|c: char| c.is_whitespace() || "\"'`".contains(c)).next().unwrap_or("");
    // The first one may only be a word in the sentence before.
    t.to_ascii_lowercase().match_indices("bearer ").any(|(i, _)| word(i).len() >= 20 && mixed(word(i), 1))
}

/// One line that gives a secret its value: `DB_PASSWORD=…`, `"apiKey": "…"`, `$env:API_KEY = "…"`.
fn given(t: &str) -> bool {
    if t.lines().count() != 1 {
        return false;
    }
    // What the shells put in front of the name.
    let shell = ["export ", "set ", "$env:"].iter().find(|s| t.get(..s.len()).is_some_and(|b| b.eq_ignore_ascii_case(s)));
    let t = t[shell.map_or(0, |s| s.len())..].trim_end_matches([',', ';']);
    let Some((name, value)) = t.split_once(['=', ':']) else { return false };
    let quotes = |c: char| c.is_whitespace() || "\"'`".contains(c);
    let (name, value) = (name.trim_matches(quotes), value.trim_matches(quotes));
    if name.len() > 60 || !name.bytes().all(|b| b.is_ascii_alphanumeric() || b"_-.".contains(&b)) {
        return false;
    }
    let name = name.replace(['_', '-', '.'], "").to_ascii_lowercase();
    // `<yours>`, `${NAME}` and `read(name)` are only where it goes.
    let place = value.contains(['<', '(', '{', '[', '$']) || value.contains(char::is_whitespace);
    NAMES.iter().any(|n| name.ends_with(n)) && value.len() >= 8 && !place && mixed(value, 1)
}

#[cfg(test)]
mod tests {
    use super::*;
    /// Put together here, so that nobody who searches the source for lost keys is alarmed.
    fn made(start: &str, n: usize) -> String {
        start.to_string() + &"a7Kq2Zx9Lm4Tb8Wd1Rf6".repeat(6)[..n]
    }
    #[test]
    fn leaves_out_keys() {
        let signed = format!("{}.{}.{}", made("eyJ", 20), made("eyJ", 30), made("", 43));
        for t in [
            made("ghp_", 36),
            made("github_pat_", 82),
            made("sk-proj-", 48),
            made("sk_live_", 24),
            made("xoxb-", 40),
            made("AIza", 35),
            format!("{}IOSFODNN7ABCDEFG", "AKIA"),
            format!("  {signed}\n"),
            format!("Authorization: Bearer {}", made("", 32)),
            format!("curl https://a.example/v1 -H 'authorization: bearer {}'", made("", 32)),
            format!("Here is the token, mind it: {}.", made("glpat-", 20)),
            format!("SERVICE_KEY=\"{}\"\nPORT=80", made("sk-", 48)),
            "DB_PASSWORD=hunter2hunter2".into(),
            "export CLIENT_SECRET='9f8e7d6c5b4a'".into(),
            "\"apiKey\": \"abcd1234efgh\",".into(),
            "$env:API_KEY = \"abcd1234efgh\"".into(),
            "$Env:DB_PASSWORD='hunter2hunter2'".into(),
            "set API_KEY=abcd1234efgh".into(),
            "set \"API_KEY=abcd1234efgh\"".into(),
            format!("Send the bearer token along, as in\nAuthorization: Bearer {}", made("", 32)),
            "password: Summer2026!".into(),
            format!("-----BEGIN OPENSSH {} KEY-----\n{}\n", "PRIVATE", made("b3Bl", 100)),
        ] {
            assert!(looks_secret(&t), "{t}");
        }
    }
    #[test]
    fn keeps_everything_else() {
        let link = format!("https://a.example/map?key={}", made("AIza", 35));
        for t in [
            "",
            "Hello, this is an ordinary message with a few words in it",
            "be6c3218a0d94c1f7be2239f4d5a6b7c8d9e0f12",
            "https://a.example/owner/repo/commit/be6c3218a0d94c1f7be2239f4d5a6b7c8d9e0f12",
            &link,
            "https://a.example/reset?password=1&next=token",
            "550e8400-e29b-41d4-a716-446655440000",
            "e3b0c44298fc1c149afbf4c8996fb92427ae41e4649b934ca495991b7852b855  smooth.exe",
            "DE89 3704 0044 0532 0130 00",
            "someone@mail.example",
            r"C:\Users\Someone\Documents\password manager.docx",
            "sk-loading-spinner-container-2-wrapper",
            "sk-short",
            "ghp_xxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxxx1",
            "The password: ask Eva, she wrote it down in 2024",
            "Wi-Fi password: welcome2026",
            "Password: required",
            "let token = get_token();",
            "API_KEY=<your-key-1234>",
            "API_KEY=${MY_KEY_123}",
            "apiKey: process.env.API_KEY",
            "password: string;",
            "const password = await read(\"field1\");",
            "PASSWORD_RESET_DAYS=30",
            "$env:API_KEY = $env:OTHER_KEY_2",
            "set PATH=C:\\Tools2\\bin",
            "Set the password: it is on the note from 2024",
            "next_page_token=abcd1234efgh",
            "a bearer of bad news from 1914-1918, he said",
            "-----BEGIN CERTIFICATE-----\nMIIDdzCCAl+gAwIBAgIEAgAAuTANBgkqhkiG9w0BAQUFADBaMQswCQYDVQQGEwJJ\n-----END CERTIFICATE-----",
            "The file begins with -----BEGIN PRIVATE KEY----- and ends with -----END PRIVATE KEY-----.",
        ] {
            assert!(!looks_secret(t), "{t}");
        }
    }
    #[test]
    fn a_book_is_read_only_at_its_beginning() {
        let far = "ż ".repeat(20_000) + &made("ghp_", 36);
        assert!(!looks_secret(&far));
    }
}
