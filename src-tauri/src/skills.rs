use crate::util::{self, err, text, R};
use serde_json::{json, Value};
use std::{
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
};
#[cfg(test)]
use unicode_normalization::{char::is_combining_mark, UnicodeNormalization};
#[cfg(test)]
fn fold(s: &str) -> String {
    s.to_lowercase()
        .replace('đ', "d")
        .nfkd()
        .filter(|c| !is_combining_mark(*c))
        .map(|c| if c.is_alphanumeric() { c } else { ' ' })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}
fn regular(path: &Path, dir: bool) -> bool {
    let Ok(m) = fs::symlink_metadata(path) else {
        return false;
    };
    if m.file_type().is_symlink() || m.is_dir() != dir || (!dir && !m.is_file()) {
        return false;
    }
    #[cfg(windows)]
    {
        use std::os::windows::fs::MetadataExt;
        if m.file_attributes() & 0x400 != 0 {
            return false;
        }
    }
    true
}
fn safe_read(path: &Path) -> R<String> {
    if !regular(path, false) || path.ancestors().skip(1).any(|p| !regular(p, true)) {
        return Err("Đường dẫn skill bị chuyển hướng.".into());
    }
    let mut options = File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt;
        options.custom_flags(0x00200000);
    }
    let f = options.open(path).map_err(err)?;
    #[cfg(windows)]
    {
        use std::os::windows::io::AsRawHandle;
        use windows_sys::Win32::Storage::FileSystem::{
            GetFileInformationByHandle, BY_HANDLE_FILE_INFORMATION,
        };
        let mut info: BY_HANDLE_FILE_INFORMATION = unsafe { std::mem::zeroed() };
        if unsafe { GetFileInformationByHandle(f.as_raw_handle() as _, &mut info) } == 0
            || info.nNumberOfLinks != 1
            || info.dwFileAttributes & 0x400 != 0
        {
            return Err("Skill bị chuyển hướng hoặc có liên kết cứng.".into());
        }
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        if f.metadata().map_err(err)?.nlink() != 1 {
            return Err("Skill có liên kết cứng.".into());
        }
    }
    if f.metadata().map_err(err)?.len() > 320000 {
        return Err("Skill quá lớn.".into());
    }
    let mut s = String::new();
    f.take(320001).read_to_string(&mut s).map_err(err)?;
    if s.chars().count() > 80000 || s.contains('\0') || s.trim().is_empty() {
        return Err("Skill cần văn bản UTF-8 dưới 80.000 ký tự.".into());
    }
    Ok(s.trim_start_matches('\u{feff}').into())
}
fn sources(project: &str) -> Vec<(String, PathBuf)> {
    let home = PathBuf::from(std::env::var("USERPROFILE").unwrap_or_default()).join(".gemini");
    let mut roots = vec![
        ("", home.join("config/skills")),
        ("user:", home.join("skills")),
        ("antigravity:", home.join("antigravity/skills")),
    ];
    if !project.is_empty() {
        roots.extend([
            ("agent:", Path::new(project).join(".agent/skills")),
            ("agents:", Path::new(project).join(".agents/skills")),
        ]);
    }
    let mut out = vec![];
    let re = regex::Regex::new(r"^[\w-][\w.-]{0,127}$").unwrap();
    for (prefix, root) in roots {
        if root.ancestors().any(|p| !regular(p, true)) {
            continue;
        }
        let Ok(entries) = fs::read_dir(root) else {
            continue;
        };
        let mut entries = entries.filter_map(Result::ok).collect::<Vec<_>>();
        entries.sort_by_key(|e| e.file_name().to_string_lossy().to_lowercase());
        for entry in entries {
            let name = entry.file_name().to_string_lossy().into_owned();
            let p = entry.path().join("SKILL.md");
            if re.is_match(&name)
                && regular(&entry.path(), true)
                && regular(&p, false)
                && util::redact(&name) == name
            {
                out.push((format!("{prefix}{name}"), p));
            }
        }
    }
    let rules = home.join("config/GEMINI.md");
    if regular(&rules, false) {
        out.push(("global:rules".into(), rules));
    }
    out
}
fn unquote(s: &str) -> String {
    s.trim().trim_matches(['\'', '"']).trim().into()
}
fn metadata(s: &str) -> Value {
    let mut out = json!({});
    let Some(rest) = s.strip_prefix("---") else {
        return out;
    };
    let Some(end) = rest.find("\n---") else {
        return out;
    };
    let head = util::short(&rest[..end], 16384);
    let lines: Vec<_> = head.lines().collect();
    for (i, line) in lines.iter().enumerate() {
        if line.starts_with(char::is_whitespace) {
            continue;
        }
        let Some((k, v)) = line.split_once(':') else {
            continue;
        };
        if ![
            "name",
            "description",
            "triggers",
            "keywords",
            "tags",
            "context",
            "when",
            "globs",
            "paths",
            "files",
        ]
        .contains(&k)
        {
            continue;
        }
        let cont = lines[i + 1..]
            .iter()
            .take_while(|l| l.is_empty() || l.starts_with(char::is_whitespace))
            .copied()
            .collect::<Vec<_>>()
            .join(" ");
        let val = if ["", ">", ">-", ">+", "|", "|-", "|+"].contains(&v.trim()) {
            unquote(&cont)
        } else {
            unquote(v)
        };
        out[k] = json!(val.split_whitespace().collect::<Vec<_>>().join(" "));
    }
    out
}
#[cfg(test)]
fn score(item: &Value, meta: &Value, query: &str) -> usize {
    crate::skill_scoring::score(item, meta, query)
}

fn scan(project: &str, query: &str) -> Vec<(Value, usize, PathBuf)> {
    let mut out = vec![];
    let files = if project.is_empty() {
        vec![]
    } else {
        crate::git::snapshot(project)["files"]
            .as_str()
            .unwrap_or("")
            .lines()
            .map(str::to_string)
            .collect::<Vec<_>>()
    };
    for (id, path) in sources(project) {
        let Ok(body) = safe_read(&path) else { continue };
        let meta = metadata(&body);
        let name = if text(&meta, "name").is_empty() {
            id.split(':').next_back().unwrap_or("")
        } else {
            text(&meta, "name")
        };
        let item = json!({"id":id,"name":util::clean(project,name,150),"description":util::clean(project,text(&meta,"description"),1200),"size":body.len(),"suggested":false});
        let n = crate::skill_scoring::score_with_files(&item, &meta, query, &files);
        out.push((item, n, path));
    }
    out
}
pub fn catalog(project: &str, query: &str) -> Value {
    let mut out = scan(project, query);
    let mut ranks: Vec<_> = out
        .iter()
        .enumerate()
        .map(|(i, (_, s, _))| (i, *s))
        .filter(|(_, s)| *s >= 2)
        .collect();
    ranks.sort_by_key(|(_, s)| std::cmp::Reverse(*s));
    for (i, _) in ranks.into_iter().take(3) {
        out[i].0["suggested"] = json!(true);
    }
    json!(out.into_iter().map(|(v, _, _)| v).collect::<Vec<_>>())
}
pub fn instructions(project: &str, ids: &[String]) -> R<String> {
    if ids.len() > 50 {
        return Err("Chọn tối đa 50 skill.".into());
    }
    let available = sources(project);
    let mut out = String::new();
    let mut seen = std::collections::HashSet::new();
    for id in ids {
        if !seen.insert(id) {
            continue;
        }
        let (_, p) = available
            .iter()
            .find(|(s, _)| s == id)
            .ok_or("Không tìm thấy skill đã chọn.")?;
        let s = safe_read(p)?;
        out.push_str(&format!(
            "\n\n## {}\n\n{}",
            id,
            util::clean(project, &s, 80000)
        ));
        if out.chars().count() > 200000 {
            return Err("Tổng hướng dẫn skill quá 200.000 ký tự.".into());
        }
    }
    Ok(out)
}
pub fn matches(project: &str, query: &str) -> Value {
    let mut rows = scan(project, query);
    rows.sort_by_key(|(_, s, _)| std::cmp::Reverse(*s));
    json!(rows
        .into_iter()
        .filter(|(_, s, _)| *s >= 5)
        .take(2)
        .map(|(mut v, s, _)| {
            v["score"] = json!(s);
            v["reason"] = json!("Khớp ngữ cảnh skill");
            v
        })
        .collect::<Vec<_>>())
}
pub fn auto_context(project: &str, query: &str, manual: &[String]) -> (Value, String) {
    let mut records = scan(project, query);
    records.sort_by_key(|(_, score, _)| std::cmp::Reverse(*score));
    let mut active = vec![];
    let mut sections = vec![];
    for (item, score, path) in &records {
        let id = text(item, "id");
        if *score < 5 || manual.iter().any(|s| s == id) {
            continue;
        }
        if let Ok(body) = safe_read(path) {
            sections.push(format!(
                "## {}\n{}",
                id,
                util::short(&util::clean(project, &body, 80000), 8000)
            ));
            active.push(
                json!({"id":id,"name":item["name"],"reason":"Khớp ngữ cảnh skill","auto":true}),
            );
        }
        if active.len() == 2 {
            break;
        }
    }
    let index = records
        .iter()
        .filter(|(item, _, _)| {
            item["id"] != "global:rules"
                && !manual.iter().any(|s| item["id"] == *s)
                && !active.iter().any(|a| a["id"] == item["id"])
        })
        .take(20)
        .map(|(item, _, _)| {
            format!(
                "- {} ({}) {}",
                text(item, "id"),
                text(item, "name"),
                util::short(text(item, "description"), 140)
            )
        })
        .collect::<Vec<_>>()
        .join("\n");
    if !index.is_empty() {
        sections.push(format!(
            "### Mục lục skill khác chỉ đọc khi đúng ngữ cảnh\n{}",
            util::short(&index, 2800)
        ));
    }
    (json!(active), util::short(&sections.join("\n\n"), 20000))
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn accent_fold_and_metadata_lists() {
        assert_eq!(fold("tối ưu hiệu năng"), "toi uu hieu nang");
        let m = metadata(
            "---\nname: test\ndescription: >\n  one\n  two\ntriggers: [rust, sqlite]\n---\nbody",
        );
        assert_eq!(m["description"], "one two");
        assert!(text(&m, "triggers").contains("sqlite"));
    }
    #[test]
    fn auto_does_not_load_deployment_skills() {
        let item = json!({"id":"deploy","name":"deploy","description":"rust deployment"});
        assert_eq!(score(&item, &json!({}), "rust deployment"), 0);
    }
    #[test]
    fn hard_link_skills_are_rejected() {
        let t = tempfile::tempdir().unwrap();
        let original = t.path().join("source.md");
        fs::write(&original, "secret context").unwrap();
        let alias = t.path().join("SKILL.md");
        fs::hard_link(&original, &alias).unwrap();
        assert!(safe_read(&alias).is_err());
    }
}
