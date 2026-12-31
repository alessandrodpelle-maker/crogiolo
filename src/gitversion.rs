//! Versione dei programmi presi da git. Il commit da solo («0.0+git943d468») fa credere al sistema
//! che il pacchetto sia più vecchio di quello della distro. Si parte dal numero scritto dal progetto
//! e dall'ultima versione pubblicata (i tag), e l'ordine resta giusto:
//!
//! - «3.6.0-dev» → «3.6.0~dev+git20261215.943d468», più vecchia della 3.6.0 finale;
//! - «2.1.4», già pubblicata → «2.1.4+git20261215.ccf6f06», più nuova della 2.1.4;
//! - «2.2.0», non ancora pubblicata → «2.2.0~git20261215.ccf6f06».
//!
//! La data tiene in ordine due compilazioni dello stesso numero. In «dpkg» e «rpm» ciò che segue
//! «~» viene prima del numero da solo, ciò che segue «+» dopo.

use crate::updates::version_key;
use std::path::{Path, PathBuf};

/// Dentro .git: commit, versione del tag su quel commit (o niente), ultima versione pubblicata.
const NOTE: &str = "crogiolo-tag";

fn git(dir: &Path, args: &[&str]) -> Option<String> {
    let d = dir.display().to_string();
    let mut a = vec!["-c", "safe.directory=*", "-C", &d];
    a.extend(args);
    crate::runner::capture("git", &a).map(|t| t.trim().to_string()).filter(|t| !t.is_empty())
}

const WORDS: [&str; 10] = ["dev", "alpha", "beta", "rc", "pre", "git", "snapshot", "next", "unstable", "nightly"];

/// «3.6.0~dev», ma non «3.6.0~dfsg», che è quella finale riconfezionata dalla distro.
pub fn is_trial(v: &str) -> bool {
    v.split_once('~').is_some_and(|(_, r)| WORDS.iter().any(|w| r.starts_with(w)))
}

/// «3.6.0-dev» → «3.6.0~dev», «1.2rc1» → «1.2~rc1». Le altre restano uguali: «1.0.2k» e «1.2+dev»
/// vengono dopo il numero.
pub fn prerelease(v: &str) -> String {
    let end = v.find(|c: char| !c.is_ascii_digit() && c != '.').unwrap_or(v.len());
    let number = v[..end].trim_end_matches('.');
    let rest = v[end..].trim_start_matches(['-', '_', '.']);
    if number.is_empty() || !WORDS.iter().any(|w| rest.to_lowercase().starts_with(w)) {
        return v.to_string();
    }
    format!("{number}~{rest}")
}

/// La versione senza la data e il commit aggiunti qui.
pub fn without_commit(v: &str) -> &str {
    let Some(i) = v.rfind("git") else { return v };
    let Some((date, commit)) = v[i + 3..].split_once('.') else { return v };
    let ours = i > 0 && v[..i].ends_with(['+', '~']) && date.len() == 8 && date.bytes().all(|b| b.is_ascii_digit()) && commit.len() == 7 && commit.bytes().all(|b| b.is_ascii_hexdigit());
    if ours { &v[..i - 1] } else { v }
}

/// Le versioni pubblicate tra i nomi dei tag. Un repository può avere anche tag di altre parti
/// («libfoo-5.0») o giornalieri: valgono quelli senza nome davanti o con «v», altrimenti il gruppo
/// più numeroso.
fn released<'a>(tags: impl Iterator<Item = &'a str>) -> Option<String> {
    let mut groups: std::collections::BTreeMap<String, Vec<String>> = Default::default();
    for t in tags {
        let prefix = t[..t.find(|c: char| c.is_ascii_digit()).unwrap_or(t.len())].to_lowercase();
        let prefix = if prefix == "v" { String::new() } else { prefix };
        if let Some(v) = tag_version(t).filter(|v| !v.contains('~')) {
            groups.entry(prefix).or_default().push(v);
        }
    }
    let plain = groups.remove("");
    let best = plain.or_else(|| groups.into_values().max_by_key(Vec::len))?;
    best.into_iter().max_by_key(|v| version_key(v))
}

/// «v3.5.3» → «3.5.3», «release-5.8.0-rc1» → «5.8.0~rc1». Niente se non è una versione.
fn tag_version(t: &str) -> Option<String> {
    let v = crate::detect::git_version(t)?;
    let v = prerelease(&v.replace("+rc", "-rc").replace("+beta", "-beta").replace("+alpha", "-alpha").replace("+pre", "-pre").replace("+dev", "-dev"));
    (!v.starts_with("0.0+git") && v.contains('.')).then_some(v)
}

fn note_file(dir: &Path) -> PathBuf {
    dir.join(".git").join(NOTE)
}

/// Dopo «git clone»: la copia ha un solo commit e nessun tag. L'elenco dei tag del sito sono pochi KB,
/// la storia può essere di centinaia di MB.
pub fn remember_tags(dir: &Path, url: &str) {
    let Some(head) = git(dir, &["rev-parse", "HEAD"]) else { return };
    let Some(list) = crate::runner::capture("git", &["ls-remote", "--tags", url]) else { return };
    let _ = std::fs::write(note_file(dir), note(&head, &list));
}

fn note(head: &str, list: &str) -> String {
    let rows: Vec<(&str, &str)> = list.lines().filter_map(|l| l.split_once('\t')).filter_map(|(c, r)| Some((c, r.strip_prefix("refs/tags/")?))).collect();
    // Di un tag annotato la riga «^{}» dice il commit.
    let exact = rows.iter().filter(|(c, _)| *c == head).filter_map(|(_, t)| tag_version(t.trim_end_matches("^{}"))).max_by_key(|v| version_key(v));
    let last = released(rows.iter().map(|(_, t)| *t).filter(|t| !t.ends_with("^{}")));
    format!("{head}\n{}\n{}\n", exact.unwrap_or_default(), last.unwrap_or_default())
}

/// (versione di questo commit se ha un tag, ultima pubblicata).
fn tags(dir: &Path, head: &str) -> (Option<String>, Option<String>) {
    let some = |s: Option<&str>| s.map(str::to_string).filter(|s| !s.is_empty());
    if let Ok(t) = std::fs::read_to_string(note_file(dir)) {
        let l: Vec<&str> = t.lines().collect();
        if l.first() == Some(&head) {
            return (some(l.get(1).copied()), some(l.get(2).copied()));
        }
    }
    let exact = git(dir, &["tag", "--points-at", "HEAD"]).and_then(|t| t.lines().filter_map(tag_version).max_by_key(|v| version_key(v)));
    let last = git(dir, &["tag", "--merged", "HEAD"]).and_then(|t| released(t.lines()));
    (exact, last)
}

/// La versione di un progetto con il suo archivio git; `declared` è quella scritta nei suoi file.
pub fn version(dir: &Path, declared: Option<&str>) -> Option<String> {
    let line = git(dir, &["log", "-1", "--date=format:%Y%m%d", "--format=%H %cd"])?;
    let (head, date) = line.split_once(' ')?;
    let (exact, last) = tags(dir, head);
    Some(exact.unwrap_or_else(|| compose(declared, last.as_deref(), &format!("git{date}.{}", head.get(..7).unwrap_or(head)))))
}

fn compose(declared: Option<&str>, last: Option<&str>, commit: &str) -> String {
    let d = declared.map(prerelease);
    // Numeri che sono anni («2024.05») accanto a una versione «1.2» contano un'altra cosa.
    let year = |v: &str| version_key(v).first().is_some_and(|n| *n > 1900);
    let last = last.filter(|l| d.as_deref().is_none_or(|d| year(l) == year(d)));
    match (d, last) {
        (None, None) => format!("0.0+{commit}"),
        (None, Some(l)) => format!("{l}+{commit}"),
        // Senza tag non si sa se il numero è già uscito: resta com'è.
        (Some(d), None) if !d.contains('~') => d,
        (Some(d), None) => format!("{d}+{commit}"),
        (Some(d), Some(l)) => {
            if !crate::updates::newer(&d, l) {
                format!("{l}+{commit}")
            } else if d.contains('~') {
                format!("{d}+{commit}")
            } else {
                format!("{d}~{commit}")
            }
        }
    }
}

/// Versione in un configure.ac, anche scritta con le macro: «AC_INIT([htop],
/// [m4_join([-],m4_defn([htop_release_version]),…)])» con «m4_define([htop_release_version],
/// [3.6.0-dev])» sopra. Ciò che esce da un comando (m4_esyscmd) non si sa.
pub fn autoconf(text: &str) -> Option<String> {
    let clean: String = text.lines().filter(|l| !l.trim_start().starts_with("dnl") && !l.trim_start().starts_with('#')).collect::<Vec<_>>().join("\n");
    let mut defs: std::collections::HashMap<String, String> = Default::default();
    for key in ["m4_define(", "define(", "m4_define_default("] {
        for (i, _) in clean.match_indices(key) {
            let a = arguments(&clean[i + key.len()..]);
            if let [name, value, ..] = &a[..] {
                defs.entry(bare(name)).or_insert_with(|| value.clone());
            }
        }
    }
    let args = arguments(clean.split_once("AC_INIT(")?.1);
    let mut value = args.get(1)?.clone();
    for _ in 0..6 {
        value = expand(&value, &defs);
    }
    let value = bare(&value);
    // La prima parola che è un numero con almeno un punto.
    value.split([',', '(', ')', ' ', '"', '\'', '\n']).map(|w| w.trim_matches('-')).find(|w| {
        w.starts_with(|c: char| c.is_ascii_digit()) && w.contains('.') && !w.ends_with('.') && !w.contains("..") && w.chars().all(|c| c.is_ascii_alphanumeric() || ".+-~_".contains(c))
    }).map(str::to_string)
}

fn bare(t: &str) -> String {
    t.replace(['[', ']'], "").trim().to_string()
}

/// Sostituisce una volta i nomi definiti con il loro valore.
fn expand(t: &str, defs: &std::collections::HashMap<String, String>) -> String {
    let t = t.replace("m4_defn", "");
    if t.contains("syscmd") {
        return String::new();
    }
    let word = |c: char| c.is_ascii_alphanumeric() || c == '_';
    let mut out = String::new();
    let mut rest = t.as_str();
    while let Some(c) = rest.chars().next() {
        let end = if word(c) { rest.find(|c| !word(c)).unwrap_or(rest.len()) } else { c.len_utf8() };
        let w = &rest[..end];
        match defs.get(w) {
            Some(v) if v.contains("syscmd") => {}
            // «m4_defn([nome])»: le parentesi attorno non sono parte del valore.
            Some(v) => {
                let call = out.trim_end().ends_with("([") && rest[end..].starts_with("])");
                if call {
                    out.truncate(out.trim_end().len() - 2);
                    rest = &rest[2..];
                }
                out.push_str(&bare(v));
            }
            None => out.push_str(w),
        }
        rest = &rest[end..];
    }
    out
}

/// Gli argomenti di una macro, dal testo dopo la parentesi aperta.
fn arguments(t: &str) -> Vec<String> {
    let mut v = vec![String::new()];
    let (mut round, mut square) = (0, 0);
    for c in t.chars().take(3000) {
        match c {
            '[' => square += 1,
            ']' => square -= 1,
            '(' if square == 0 => round += 1,
            ')' if square == 0 && round == 0 => break,
            ')' if square == 0 => round -= 1,
            ',' if square == 0 && round == 0 => {
                v.push(String::new());
                continue;
            }
            _ => {}
        }
        v.last_mut().unwrap().push(c);
    }
    v
}

#[cfg(test)]
mod tests {
    use super::*;

    const C: &str = "git20261215.943d468";

    #[test]
    fn ordine_delle_versioni() {
        let v = |d: Option<&str>, l: Option<&str>| compose(d, l, C);
        assert_eq!(v(Some("3.6.0-dev"), Some("3.5.3")), "3.6.0~dev+git20261215.943d468");
        assert_eq!(v(Some("2.1.5devel"), Some("2.1.4")), "2.1.5~devel+git20261215.943d468");
        assert_eq!(v(Some("2.1.4"), Some("2.1.4")), "2.1.4+git20261215.943d468");
        assert_eq!(v(Some("2.2.0"), Some("2.1.4")), "2.2.0~git20261215.943d468");
        // Numero dimenticato nei file, o già superato.
        assert_eq!(v(Some("1.0"), Some("2.1.4")), "2.1.4+git20261215.943d468");
        assert_eq!(v(Some("2.1.4-dev"), Some("2.1.4")), "2.1.4+git20261215.943d468");
        assert_eq!(v(None, Some("2.1.4")), "2.1.4+git20261215.943d468");
        assert_eq!(v(Some("1.2"), Some("2024.05")), "1.2");
        assert_eq!(v(Some("1.2"), None), "1.2");
        assert_eq!(v(None, None), "0.0+git20261215.943d468");
        // Lo stesso con chi le confronta davvero.
        if crate::detect::which("dpkg").is_some() {
            let lt = |a: &str, b: &str| std::process::Command::new("dpkg").args(["--compare-versions", a, "lt", b]).status().unwrap().success();
            for (a, b) in [
                ("3.6.0~dev+git20261215.943d468-1", "3.6.0-1"),
                ("3.5.3-1", "3.6.0~dev+git20261215.943d468-1"),
                ("2.1.4-1", "2.1.4+git20261215.943d468-1"),
                ("2.1.4+git20261215.943d468-1", "2.1.4+git20261216.0000000-1"),
                ("2.1.4+git20261215.943d468-1", "2.1.5-1"),
                ("2.2.0~git20261215.943d468-1", "2.2.0-1"),
                ("0.0+gitccf6f06-1", "2.1.5~devel+git20261215.943d468-1"),
            ] {
                assert!(lt(a, b), "{a} < {b}");
            }
        }
        for (a, b) in [("2.1.5", "2.1.4+git20261215.943d468"), ("3.6.0", "3.6.0~dev+git20261215.943d468")] {
            assert!(crate::updates::newer(a, b), "{a} > {b}");
        }
        assert!(!crate::updates::newer("3.6.0", "3.6.0~dfsg") && !crate::updates::newer("3.6.0-rc2", "3.6.0~rc1"));
        assert!(!crate::updates::newer("3.5.3", "3.6.0~dev+git20261215.943d468") && !crate::updates::newer("2.1.4", "2.1.4+git20261215.943d468"));
    }

    #[test]
    fn versioni_di_prova() {
        for (a, b) in [("3.6.0-dev", "3.6.0~dev"), ("1.2rc1", "1.2~rc1"), ("1.2.0.dev0", "1.2.0~dev0"), ("1.0.2k", "1.0.2k"), ("1.2+dev", "1.2+dev"), ("25.6.0+ds", "25.6.0+ds"), ("dev", "dev")] {
            assert_eq!(prerelease(a), b);
        }
        assert_eq!(without_commit("2.1.4+git20261215.943d468"), "2.1.4");
        assert_eq!(without_commit("2.2.0~git20261215.943d468"), "2.2.0");
        assert_eq!(without_commit("5.0.3+git20151221.80e144e+dfsg"), "5.0.3+git20151221.80e144e+dfsg");
        assert_eq!(without_commit("0.0+gitabc"), "0.0+gitabc");
    }

    #[test]
    fn tag_del_sito() {
        let list = "aaa\trefs/tags/v2.1.4\nbbb\trefs/tags/v2.1.4^{}\nccc\trefs/tags/v2.2.0-rc1\nddd\trefs/tags/libfoo-9.0\neee\trefs/tags/nightly\n";
        assert_eq!(note("zzz", list), "zzz\n\n2.1.4\n");
        assert_eq!(note("bbb", list), "bbb\n2.1.4\n2.1.4\n");
        assert_eq!(note("ccc", list), "ccc\n2.2.0~rc1\n2.1.4\n");
        assert_eq!(released(["app-1.0", "app-1.2", "lib-7.1"].into_iter()).as_deref(), Some("1.2"));
        assert_eq!(released(["REL_18_1", "REL_9_6"].into_iter()).as_deref(), Some("18.1"));
        assert_eq!(released(["ultimo"].into_iter()), None);
    }

    #[test]
    fn configure_con_le_macro() {
        let htop = "m4_define([htop_git_version],\n   m4_normalize(m4_esyscmd([git describe --tags || echo ''])))\nm4_define([htop_release_version], [3.6.0-dev])\n\
                    AC_PREREQ([2.69])\nAC_INIT([htop], [m4_join([-],m4_defn([htop_release_version]),m4_defn([htop_git_version]))], [htop@groups.io], [], [https://htop.dev/])\n";
        assert_eq!(autoconf(htop).as_deref(), Some("3.6.0-dev"));
        assert_eq!(autoconf("AC_INIT([galculator], [2.1.5devel])\n").as_deref(), Some("2.1.5devel"));
        let gnome = "m4_define([a_major], [3])\nm4_define([a_minor], [24])\nm4_define([a_version], [a_major.a_minor.1])\nAC_INIT([a],[a_version],[x])\n";
        assert_eq!(autoconf(gnome).as_deref(), Some("3.24.1"));
        let defn = "define([_maj],[1])\ndefine([_min],[7])\nAC_INIT([x], m4_defn([_maj]).m4_defn([_min]))\n";
        assert_eq!(autoconf(defn).as_deref(), Some("1.7"));
        assert_eq!(autoconf("AC_INIT([foo], m4_esyscmd([./ver 1.2]))\n"), None);
        assert_eq!(autoconf("AC_INIT(src/main.c)\nAM_INIT_AUTOMAKE(x, 1.2)\n"), None);
    }

    #[test]
    fn archivio_git_locale() {
        let d = std::env::temp_dir().join(format!("ci-gitver-{}", std::process::id()));
        std::fs::create_dir_all(&d).unwrap();
        let g = |a: &[&str]| assert!(std::process::Command::new("git").arg("-C").arg(&d).args(["-c", "user.name=x", "-c", "user.email=x@x", "-c", "commit.gpgsign=false"]).args(a).env("GIT_COMMITTER_DATE", "2026-12-15T10:00:00Z").output().unwrap().status.success());
        g(&["init", "-q"]);
        g(&["commit", "-q", "--allow-empty", "-m", "a"]);
        assert!(version(&d, None).unwrap().starts_with("0.0+git20261215."));
        g(&["tag", "v1.2"]);
        assert_eq!(version(&d, Some("1.2-dev")).as_deref(), Some("1.2"));
        g(&["commit", "-q", "--allow-empty", "-m", "b"]);
        assert!(version(&d, Some("1.3")).unwrap().starts_with("1.3~git20261215."));
        std::fs::remove_dir_all(&d).unwrap();
    }
}
