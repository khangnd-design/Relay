use crate::{
    storage::key,
    util::{self, err, R},
};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::{
    fs,
    path::{Path, PathBuf},
    time::Duration,
};
fn run(path: &str, args: &[&str], input: Option<&[u8]>, index: Option<&Path>) -> R<Vec<u8>> {
    let mut c = util::command("git");
    let env = util::environment(false)
        .into_iter()
        .filter(|(k, _)| !k.to_uppercase().starts_with("GIT_"))
        .collect::<std::collections::HashMap<_, _>>();
    c.env_clear()
        .envs(env)
        .env("GIT_TERMINAL_PROMPT", "0")
        .env("GIT_OPTIONAL_LOCKS", "0")
        .env("GIT_NO_LAZY_FETCH", "1")
        .env("GIT_ALLOW_PROTOCOL", "")
        .env("LC_ALL", "C");
    if let Some(index) = index {
        c.env("GIT_INDEX_FILE", index);
    }
    c.current_dir(path)
        .args([
            "--no-pager",
            "-c",
            "core.fsmonitor=false",
            "-c",
            "core.hooksPath=NUL",
            "-c",
            "core.quotePath=false",
            "-c",
            "color.ui=false",
        ])
        .args(args);
    let out = util::capture(c, input, Duration::from_secs(30))?;
    if out.code != 0 {
        return Err(format!(
            "Git không hoàn tất thao tác. {}",
            util::clean(path, &String::from_utf8_lossy(&out.stderr), 400)
        ));
    }
    Ok(out.stdout)
}
fn string(path: &str, args: &[&str]) -> R<String> {
    Ok(String::from_utf8_lossy(&run(path, args, None, None)?)
        .trim()
        .into())
}
pub fn is_repo(path: &str) -> bool {
    if path.is_empty() || !Path::new(path).join(".git").exists() {
        return false;
    }
    match string(
        path,
        &["rev-parse", "--show-toplevel", "--verify", "HEAD^{commit}"],
    ) {
        Ok(v) => v.lines().count() == 2 && key(v.lines().next().unwrap_or("")) == key(path),
        Err(_) => false,
    }
}
pub fn snapshot(path: &str) -> Value {
    let files = string(
        path,
        &[
            "status",
            "--short",
            "--untracked-files=all",
            "--ignore-submodules=all",
            "--no-renames",
            "--",
            ".",
        ],
    )
    .unwrap_or_else(|_| "Không có thông tin Git.".into());
    let stat = string(
        path,
        &[
            "diff",
            "--stat=512,450,60",
            "--no-ext-diff",
            "--no-textconv",
            "--relative",
            "HEAD",
            "--",
            ".",
        ],
    )
    .unwrap_or_default();
    json!({"files":util::clean(path,&files,4000),"stat":util::clean(path,&stat,2400)})
}
fn target(base: &Path, p: &str) -> R<PathBuf> {
    fn redirected(path: &Path) -> R<bool> {
        let meta = fs::symlink_metadata(path).map_err(err)?;
        #[cfg(windows)]
        {
            use std::os::windows::fs::MetadataExt;
            if meta.file_attributes() & 0x400 != 0 {
                return Ok(true);
            }
        }
        Ok(meta.file_type().is_symlink())
    }
    let root = base.join("worktrees");
    let p = PathBuf::from(p);
    let name = p
        .file_name()
        .ok_or("Đường dẫn Worktree không hợp lệ.")?
        .to_string_lossy();
    if !regex::Regex::new(r"^[A-Za-z0-9_-]{1,64}$")
        .unwrap()
        .is_match(&name)
        || p.parent() != Some(root.as_path())
    {
        return Err("Đường dẫn Worktree không hợp lệ.".into());
    }
    if root.exists() && redirected(&root)? {
        return Err("Thư mục Worktree bị chuyển hướng.".into());
    }
    if p.exists()
        && (redirected(&p)?
            || key(p.to_str().ok_or("Đường dẫn không hợp lệ.")?)
                != key(&format!(
                    "{}{}{}",
                    root.display(),
                    std::path::MAIN_SEPARATOR,
                    name
                )))
    {
        return Err("Worktree bị chuyển hướng.".into());
    }
    Ok(p)
}
pub fn validate(project: &str, base: &Path, wt: &Value) -> R<PathBuf> {
    let path = util::required(wt, "path", 1000)?;
    let p = target(base, path)?;
    let expected = format!("relay/{}", p.file_name().unwrap().to_string_lossy());
    if !is_repo(project) || !p.join(".git").is_file() || wt["branch"] != expected {
        return Err("Worktree hoặc nhánh không khớp dự án.".into());
    }
    let records = string(project, &["worktree", "list", "--porcelain"])?;
    let matches = records.split("\n\n").any(|r| {
        r.lines()
            .any(|l| l == format!("branch refs/heads/{expected}"))
            && r.lines()
                .next()
                .is_some_and(|l| key(l.trim_start_matches("worktree ")) == key(path))
    });
    if !matches {
        return Err("Worktree không được đăng ký với dự án.".into());
    }
    let a = string(
        project,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    let b = string(
        path,
        &["rev-parse", "--path-format=absolute", "--git-common-dir"],
    )?;
    if key(&a) != key(&b)
        || string(path, &["symbolic-ref", "HEAD"])? != format!("refs/heads/{expected}")
    {
        return Err("Không thể xác thực Worktree.".into());
    }
    Ok(p)
}
fn paths(project: &str, base: &Path, slug: &str) -> R<Vec<PathBuf>> {
    if !regex::Regex::new(r"^[A-Za-z0-9_-]{1,40}$")
        .unwrap()
        .is_match(slug)
    {
        return Err("Tên Worktree không hợp lệ.".into());
    }
    let mut paths = vec![];
    if slug.starts_with("chat-") {
        let hash = format!("{:x}", Sha256::digest(key(project).as_bytes()));
        paths.push(
            base.join("worktrees")
                .join(format!("{slug}-{}", &hash[..12])),
        );
    }
    paths.push(base.join("worktrees").join(slug));
    Ok(paths)
}
pub fn find(project: &str, base: &Path, slug: &str) -> Option<Value> {
    for p in paths(project, base, slug).ok()? {
        let wt = json!({"path":p.to_string_lossy(),"branch":format!("relay/{}",p.file_name()?.to_string_lossy())});
        if validate(project, base, &wt).is_ok() {
            return Some(wt);
        }
    }
    None
}
pub fn create(project: &str, base: &Path, slug: &str) -> R<Value> {
    if !is_repo(project) {
        return Err("Hãy mở thư mục gốc kho Git có commit để dùng Worktree.".into());
    }
    if let Some(w) = find(project, base, slug) {
        return Ok(w);
    }
    let p = paths(project, base, slug)?.remove(0);
    fs::create_dir_all(p.parent().unwrap()).map_err(err)?;
    target(base, p.to_str().ok_or("Đường dẫn không hợp lệ.")?)?;
    if p.exists() {
        return Err("Thư mục Worktree đã có dữ liệu.".into());
    }
    let branch = format!("relay/{}", p.file_name().unwrap().to_string_lossy());
    string(
        project,
        &[
            "worktree",
            "add",
            "-b",
            &branch,
            p.to_str().unwrap(),
            "HEAD",
        ],
    )?;
    Ok(json!({"path":p.to_string_lossy(),"branch":branch}))
}
pub fn apply(project: &str, base: &Path, wt: &Value) -> R<Value> {
    let p = validate(project, base, wt)?;
    let path = p.to_str().ok_or("Đường dẫn không hợp lệ.")?;
    let branch = format!("refs/heads/{}", util::text(wt, "branch"));
    let fork = string(project, &["merge-base", "HEAD", &branch])?;
    if !run(path, &["ls-files", "--unmerged", "-z"], None, None)?.is_empty() {
        return Err("Hãy xử lý xung đột trong Worktree.".into());
    }
    let temp = tempfile::tempdir().map_err(err)?;
    let index = temp.path().join("index");
    let entries = run(path, &["ls-files", "--stage", "-z"], None, None)?;
    run(
        path,
        &["update-index", "-z", "--index-info"],
        Some(&entries),
        Some(&index),
    )?;
    run(path, &["add", "-N", "--", "."], None, Some(&index))?;
    let patch = run(
        path,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--no-renames",
            "--binary",
            "--src-prefix=a/",
            "--dst-prefix=b/",
            &fork,
        ],
        None,
        Some(&index),
    )?;
    if patch.is_empty() {
        return Err("Worktree chưa có thay đổi để áp.".into());
    }
    let names = run(
        path,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-only",
            "-z",
            &fork,
        ],
        None,
        Some(&index),
    )?;
    let names = String::from_utf8_lossy(&names);
    let dirty = run(
        project,
        &[
            "status",
            "--porcelain=v1",
            "-z",
            "--no-renames",
            "--untracked-files=all",
        ],
        None,
        None,
    )?;
    let dirty = String::from_utf8_lossy(&dirty);
    for row in dirty.split('\0').filter(|r| r.len() > 3) {
        if names.split('\0').any(|n| n.eq_ignore_ascii_case(&row[3..])) {
            return Err("Bản vá xung đột với tệp đang sửa trong dự án.".into());
        }
    }
    let files = run(
        path,
        &[
            "diff",
            "--no-ext-diff",
            "--no-textconv",
            "--name-status",
            &fork,
        ],
        None,
        Some(&index),
    )?;
    let stat = run(
        path,
        &["diff", "--no-ext-diff", "--no-textconv", "--stat", &fork],
        None,
        Some(&index),
    )?;
    run(
        project,
        &["apply", "--check", "--whitespace=nowarn", "-"],
        Some(&patch),
        None,
    )?;
    run(
        project,
        &["apply", "--whitespace=nowarn", "-"],
        Some(&patch),
        None,
    )?;
    Ok(
        json!({"applied":true,"files":util::clean(project,&String::from_utf8_lossy(&files),4000),"stat":util::clean(project,&String::from_utf8_lossy(&stat),2400)}),
    )
}
pub fn remove(project: &str, base: &Path, wt: &Value) -> R<()> {
    let p = validate(project, base, wt)?;
    let branch = util::text(wt, "branch");
    run(
        project,
        &[
            "merge-base",
            "--is-ancestor",
            &format!("refs/heads/{branch}"),
            "HEAD",
        ],
        None,
        None,
    )
    .map_err(|_| "Nhánh Worktree có commit chưa hợp nhất.".to_string())?;
    string(
        project,
        &["worktree", "remove", "--force", p.to_str().unwrap()],
    )?;
    string(project, &["branch", "-d", "--", branch])?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    fn repo() -> tempfile::TempDir {
        let t = tempfile::tempdir().unwrap();
        let p = t.path().to_str().unwrap();
        string(p, &["init"]).unwrap();
        string(
            p,
            &[
                "-c",
                "user.name=Relay Test",
                "-c",
                "user.email=relay@example.invalid",
                "commit",
                "--allow-empty",
                "-m",
                "initial",
            ],
        )
        .unwrap();
        t
    }
    #[test]
    fn worktree_patch_includes_untracked_unicode_and_keeps_index() {
        let t = repo();
        let base = tempfile::tempdir().unwrap();
        let p = t.path().to_str().unwrap();
        let wt = create(p, base.path(), "t1").unwrap();
        let path = util::text(&wt, "path");
        fs::write(Path::new(path).join("tiếng Việt.txt"), "hello 🦀").unwrap();
        let before = string(p, &["diff", "--cached"]).unwrap();
        apply(p, base.path(), &wt).unwrap();
        assert_eq!(
            fs::read_to_string(t.path().join("tiếng Việt.txt")).unwrap(),
            "hello 🦀"
        );
        assert_eq!(string(p, &["diff", "--cached"]).unwrap(), before);
    }
    #[test]
    fn reject_outside_worktree_and_subfolder() {
        let t = repo();
        let base = tempfile::tempdir().unwrap();
        let sub = t.path().join("sub");
        fs::create_dir(&sub).unwrap();
        assert!(!is_repo(sub.to_str().unwrap()));
        assert!(validate(
            t.path().to_str().unwrap(),
            base.path(),
            &json!({"path":t.path(),"branch":"relay/t1"})
        )
        .is_err());
    }
    #[test]
    fn conflicting_user_file_is_preserved() {
        let t = repo();
        let base = tempfile::tempdir().unwrap();
        let p = t.path().to_str().unwrap();
        let wt = create(p, base.path(), "conflict").unwrap();
        fs::write(Path::new(util::text(&wt, "path")).join("same.txt"), "agent").unwrap();
        fs::write(t.path().join("same.txt"), "user").unwrap();
        assert!(apply(p, base.path(), &wt).is_err());
        assert_eq!(
            fs::read_to_string(t.path().join("same.txt")).unwrap(),
            "user"
        );
        remove(p, base.path(), &wt).unwrap();
    }
}
