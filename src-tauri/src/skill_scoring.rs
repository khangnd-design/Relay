use crate::util::text;
use regex::Regex;
use serde_json::Value;
use std::{collections::HashSet, sync::OnceLock};
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};

fn config() -> &'static Value {
    static CONFIG: OnceLock<Value> = OnceLock::new();
    CONFIG.get_or_init(|| {
        serde_json::from_str(include_str!("../resources/skill-matching.json"))
            .expect("bundled skill vocabulary")
    })
}
fn plain(s: &str) -> String {
    s.to_lowercase()
        .replace('đ', "d")
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .collect()
}
fn fold(s: &str) -> String {
    plain(s)
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn stem(word: &str) -> String {
    if word.len() > 4 && word.ends_with("ies") {
        return format!("{}y", &word[..word.len() - 3]);
    }
    if word.len() > 4
        && ["ches", "shes", "xes", "zes", "ses"]
            .iter()
            .any(|s| word.ends_with(s))
    {
        return word[..word.len() - 2].into();
    }
    if word.len() > 3
        && word.ends_with('s')
        && !["ss", "us", "is"].iter().any(|s| word.ends_with(s))
    {
        return word[..word.len() - 1].into();
    }
    word.into()
}
fn stop(word: &str) -> bool {
    config()["stop"]
        .as_array()
        .unwrap()
        .iter()
        .any(|v| v == word)
}
fn terms(meta: &Value, fields: &[&str]) -> Vec<String> {
    static SPLIT: OnceLock<Regex> = OnceLock::new();
    let split = SPLIT.get_or_init(|| Regex::new(r",|\s+-\s+").unwrap());
    fields
        .iter()
        .flat_map(|key| {
            split
                .split(text(meta, key).trim_matches(['[', ']']))
                .map(|s| {
                    s.trim()
                        .trim_start_matches("- ")
                        .trim_matches(['\'', '"'])
                        .to_string()
                })
        })
        .filter(|s| !s.is_empty())
        .collect()
}
#[cfg(test)]
pub fn score(item: &Value, meta: &Value, query: &str) -> usize {
    score_with_files(item, meta, query, &[])
}
pub fn score_with_files(item: &Value, meta: &Value, query: &str, active_files: &[String]) -> usize {
    let q = fold(query);
    let padded = format!(" {q} ");
    let slug = fold(text(item, "id").split(':').next_back().unwrap_or(""));
    let names = fold(&format!("{} {}", slug, text(item, "name")));
    let names: HashSet<_> = names.split_whitespace().collect();
    let triggers = terms(meta, &["triggers", "keywords", "tags", "context", "when"]);
    static RISK: OnceLock<Regex> = OnceLock::new();
    let risk = RISK.get_or_init(|| Regex::new(config()["risk"].as_str().unwrap()).unwrap());
    let about = fold(&format!(
        "{} {} {} {}",
        slug,
        text(item, "name"),
        text(item, "description"),
        triggers.join(" ")
    ));
    if item["id"] == "global:rules" || risk.is_match(&q) || risk.is_match(&about) {
        return 0;
    }
    let query_stems: HashSet<String> = q.split_whitespace().map(stem).collect();
    let stemmed = format!(
        " {} ",
        q.split_whitespace().map(stem).collect::<Vec<_>>().join(" ")
    );
    let mut score = if !slug.is_empty() && padded.contains(&format!(" {slug} ")) {
        14
    } else {
        0
    };
    for trigger in triggers {
        let trigger = fold(&trigger)
            .split_whitespace()
            .map(stem)
            .collect::<Vec<_>>()
            .join(" ");
        if trigger.contains(' ') && stemmed.contains(&format!(" {trigger} ")) {
            score += 10;
        } else if trigger.len() >= 3 && !stop(&trigger) && query_stems.contains(&trigger) {
            score += 5;
        }
    }
    let mut candidates = query
        .split_whitespace()
        .map(|s| {
            s.trim_matches(['(', ')', '\u{0060}', '\'', '"', ',', ':', ';', '!', '?'])
                .replace('\\', "/")
                .to_lowercase()
        })
        .filter(|s| s.contains('.'))
        .collect::<Vec<_>>();
    candidates.extend(
        active_files
            .iter()
            .filter_map(|s| s.split_whitespace().next_back())
            .map(|s| s.replace('\\', "/").to_lowercase()),
    );
    for pattern in terms(meta, &["globs", "paths", "files"]) {
        let pattern = pattern.replace('\\', "/").to_lowercase();
        let regex = format!(
            "^{}$",
            regex::escape(&pattern)
                .replace(r"\*", ".*")
                .replace(r"\?", ".")
        );
        if Regex::new(&regex).is_ok_and(|r| {
            candidates
                .iter()
                .any(|c| r.is_match(c) || r.is_match(c.rsplit('/').next().unwrap_or(c)))
        }) {
            score += 9;
            break;
        }
    }
    for (concept, phrases) in config()["concepts"].as_object().unwrap() {
        if names.contains(concept.as_str())
            && phrases
                .as_array()
                .unwrap()
                .iter()
                .any(|s| padded.contains(&format!(" {} ", s.as_str().unwrap())))
        {
            score += 5;
        }
    }
    static TRIGGER: OnceLock<Regex> = OnceLock::new();
    static CLAUSES: OnceLock<Regex> = OnceLock::new();
    let trigger = TRIGGER.get_or_init(|| {
        Regex::new(&format!(
            "(?i){}",
            config()["trigger_lead"].as_str().unwrap()
        ))
        .unwrap()
    });
    let clauses =
        CLAUSES.get_or_init(|| Regex::new(r"[,.;:()/\n—–]+|\b(?:or|and|hoac|va)\b").unwrap());
    let description = plain(text(item, "description"));
    let capture = trigger.captures(&description);
    let focus = capture
        .as_ref()
        .and_then(|c| c.get(1))
        .map(|m| m.as_str())
        .unwrap_or(&description);
    let mut bigrams = HashSet::new();
    let mut description_tokens = HashSet::new();
    for clause in clauses.split(focus) {
        let words = fold(clause)
            .split_whitespace()
            .map(stem)
            .filter(|s| s.len() >= 3 && !stop(s))
            .collect::<Vec<_>>();
        for word in &words {
            if word.len() >= 4 {
                description_tokens.insert(word.clone());
            }
        }
        for pair in words.windows(2) {
            if pair[0] != pair[1] {
                bigrams.insert(format!("{} {}", pair[0], pair[1]));
            }
        }
    }
    score += (8 * bigrams
        .iter()
        .filter(|s| stemmed.contains(&format!(" {s} ")))
        .count())
    .min(24);
    score += 2 * q
        .split_whitespace()
        .collect::<HashSet<_>>()
        .iter()
        .filter(|s| s.len() >= 4 && !stop(s) && names.contains(**s))
        .count();
    let hits = query_stems
        .iter()
        .filter(|s| s.len() >= 4 && !stop(s) && description_tokens.contains(*s))
        .count();
    if hits >= 2 {
        score += (3 * hits).min(12);
    }
    score
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn python_skill_scoring_corpus() {
        let cases: Value =
            serde_json::from_str(include_str!("../resources/skill-regressions.json")).unwrap();
        let mut errors = vec![];
        for (i, case) in cases.as_array().unwrap().iter().enumerate() {
            let files = case["activeFiles"]
                .as_array()
                .map(|a| {
                    a.iter()
                        .filter_map(Value::as_str)
                        .map(str::to_string)
                        .collect::<Vec<_>>()
                })
                .unwrap_or_default();
            let actual =
                score_with_files(&case["item"], &case["meta"], text(case, "query"), &files);
            if Some(actual as u64) != case["expected"].as_u64() {
                errors.push(format!(
                    "case {i} expected {} got {actual} {}",
                    case["expected"], case
                ));
            }
        }
        assert!(errors.is_empty(), "{}", errors.join("\n"));
    }
    use serde_json::json;
    #[test]
    fn vietnamese_concepts_match_existing_vocabulary() {
        let item = json!({"id":"performance","name":"Performance","description":"Optimize code"});
        assert!(score(&item, &json!({}), "tối ưu hiệu năng cho ứng dụng") >= 5);
    }
    #[test]
    fn generic_single_description_word_is_insufficient() {
        let item = json!({"id":"careful-analysis","name":"Careful analysis","description":"Analyze customer database records"});
        assert_eq!(score(&item, &json!({}), "database"), 0);
    }
    #[test]
    fn triggers_and_globs_activate_skills() {
        let item =
            json!({"id":"db-patterns","name":"DB patterns","description":"Database maintenance"});
        assert!(
            score(
                &item,
                &json!({"triggers":"[schema migration, postgres]"}),
                "perform schema migration"
            ) >= 10
        );
        assert!(
            score(
                &item,
                &json!({"globs":"[*.sql]"}),
                "inspect migrations/001.sql"
            ) >= 9
        );
    }
}
