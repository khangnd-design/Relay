use regex::Regex;
use serde_json::Value;
use std::{
    collections::HashMap,
    fs,
    io::{Read, Write},
    path::Path,
    process::{Command, Stdio},
    sync::OnceLock,
    thread,
    time::{Duration, Instant},
};
pub type R<T> = Result<T, String>;
pub fn err(e: impl std::fmt::Display) -> String {
    e.to_string()
}
pub fn text<'a>(v: &'a Value, k: &str) -> &'a str {
    v[k].as_str().unwrap_or("")
}
pub fn required<'a>(v: &'a Value, k: &str, limit: usize) -> R<&'a str> {
    let s = v[k]
        .as_str()
        .ok_or_else(|| format!("{k} phải là văn bản."))?;
    if s.trim().is_empty() || s.contains('\0') || s.chars().count() > limit {
        return Err(format!("{k} cần từ 1 đến {limit} ký tự hợp lệ."));
    }
    Ok(s)
}
pub fn short(s: &str, n: usize) -> String {
    let chars: Vec<char> = s.chars().collect();
    if chars.len() <= n {
        return s.into();
    }
    let marker = "\n[… đã rút gọn …]\n";
    let m = marker.chars().count();
    if n <= m {
        return marker.chars().take(n).collect();
    }
    let head = (n - m) / 3;
    chars[..head]
        .iter()
        .chain(marker.chars().collect::<Vec<_>>().iter())
        .chain(chars[chars.len() - (n - m - head)..].iter())
        .collect()
}
pub fn looks_like_api_key(value: &str) -> bool {
    value
        .trim()
        .get(..3)
        .is_some_and(|prefix| prefix.eq_ignore_ascii_case("sk-"))
}

pub fn redact(s: &str) -> String {
    static PATTERNS: OnceLock<Vec<(Regex, &'static str)>> = OnceLock::new();
    let rules=PATTERNS.get_or_init(||vec![
        (Regex::new(r"(?i)\bsk-[a-z0-9_-]*\*{3,}[a-z0-9_-]*").unwrap(),"[đã ẩn]"),
        (Regex::new(r"(?s)-----BEGIN [A-Z0-9 ]*PRIVATE KEY-----.*?(?:-----END [A-Z0-9 ]*PRIVATE KEY-----|$)").unwrap(),"[đã ẩn]"),
        (Regex::new(r"(?i)\b(Bearer|Basic)([ \t]+)[A-Za-z0-9_./+=-]{10,}").unwrap(),"$1$2[đã ẩn]"),
        (Regex::new(r#"(?im)(\b(?:[A-Za-z0-9_-]{0,80}api[_-]?key|[A-Za-z0-9_-]{0,80}access[_-]?key(?:[_-]?id)?|[A-Za-z0-9_-]{0,80}secret|[A-Za-z0-9_-]{0,80}[_-]token|token|[A-Za-z0-9_-]{0,80}(?:password|passwd|pwd))\b["']?[ \t]*[:=][ \t]*)(?:"[^"\n]+"|'[^'\n]+'|[A-Za-z0-9_./+=@%-]{8,})"#).unwrap(),"$1[đã ẩn]"),
        (Regex::new(r"(?:LLM_[0-9]+_[A-Za-z0-9_-]{8,}|sk-(?:proj-|ant-)?[A-Za-z0-9_-]{20,}|AIza[A-Za-z0-9_-]{32,}|gh[pousr]_[A-Za-z0-9]{28,}|github_pat_[A-Za-z0-9_]{40,}|(?:AKIA|ASIA)[A-Z0-9]{16}|xox[baprs]-[A-Za-z0-9-]{20,}|eyJ[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,}\.[A-Za-z0-9_-]{10,})").unwrap(),"[đã ẩn]")]);
    rules.iter().fold(s.to_string(), |out, (r, to)| {
        r.replace_all(&out, *to).into_owned()
    })
}
#[cfg(test)]
#[test]
fn hides_masked_codex_key() {
    assert_eq!(
        redact("Incorrect API key provided: sk-demo********1234."),
        "Incorrect API key provided: [đã ẩn]."
    );
}

pub fn clean(path: &str, s: &str, n: usize) -> String {
    let mut out = redact(s).replace('\0', "");
    for p in [path, &std::env::var("USERPROFILE").unwrap_or_default()] {
        if p.len() > 3 {
            if let Ok(r) = Regex::new(&format!(
                "(?i){}",
                regex::escape(p).replace(r"\\", r"[\\/]")
            )) {
                out = r.replace_all(&out, "[đã ẩn]").into_owned();
            }
        }
    }
    short(&out, n)
}
pub fn environment(direct: bool) -> HashMap<String, String> {
    let keep = [
        "SYSTEMROOT",
        "WINDIR",
        "COMSPEC",
        "PATHEXT",
        "SYSTEMDRIVE",
        "USERPROFILE",
        "USERNAME",
        "USERDOMAIN",
        "HOMEDRIVE",
        "HOMEPATH",
        "APPDATA",
        "LOCALAPPDATA",
        "PROGRAMDATA",
        "PROGRAMFILES",
        "PROGRAMFILES(X86)",
        "PROGRAMW6432",
        "TEMP",
        "TMP",
        "LANG",
        "LC_ALL",
        "PROCESSOR_ARCHITECTURE",
        "NUMBER_OF_PROCESSORS",
    ];
    let mut out: HashMap<_, _> = std::env::vars()
        .filter(|(k, _)| {
            let k = k.to_uppercase();
            !([
                "CODEX_",
                "OPENAI_",
                "ANTHROPIC_",
                "GEMINI_",
                "GOOGLE_GENAI_",
            ]
            .iter()
            .any(|p| k.starts_with(p))
                || [
                    "GOOGLE_API_KEY",
                    "GOOGLE_APPLICATION_CREDENTIALS",
                    "META_MODEL_API_KEY",
                    "PYTHONPATH",
                    "PYTHONHOME",
                ]
                .contains(&k.as_str()))
                && (!direct || keep.contains(&k.as_str()))
        })
        .collect();
    if direct {
        let win = std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into());
        out.insert(
            "PATH".into(),
            format!(r"{win}\System32;{win};{win}\System32\WindowsPowerShell\v1.0"),
        );
    }
    out
}
pub fn command(exe: impl AsRef<std::ffi::OsStr>) -> Command {
    let mut c = Command::new(exe);
    c.env_clear().envs(environment(false));
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        c.creation_flags(0x08000000);
    }
    c
}
pub fn kill_tree(child: &mut std::process::Child) {
    #[cfg(windows)]
    {
        if matches!(child.try_wait(), Ok(None)) {
            let executable = std::path::PathBuf::from(
                std::env::var("SystemRoot").unwrap_or_else(|_| r"C:\Windows".into()),
            )
            .join("System32/taskkill.exe");
            let _ = command(executable)
                .args(["/PID", &child.id().to_string(), "/T", "/F"])
                .stdout(Stdio::null())
                .stderr(Stdio::null())
                .status();
        }
    }
    let _ = child.kill();
    let _ = child.wait();
}

/// The job owns descendants even when their immediate parent exits first.
pub struct ProcessJob {
    #[cfg(windows)]
    handle: windows_sys::Win32::Foundation::HANDLE,
}
impl ProcessJob {
    pub fn attach(child: &mut std::process::Child) -> R<Self> {
        #[cfg(windows)]
        {
            use std::os::windows::io::AsRawHandle;
            use windows_sys::Win32::{Foundation::CloseHandle, System::JobObjects::*};
            unsafe {
                let handle = CreateJobObjectW(std::ptr::null(), std::ptr::null());
                if handle.is_null() {
                    kill_tree(child);
                    return Err(err(std::io::Error::last_os_error()));
                }
                let mut info: JOBOBJECT_EXTENDED_LIMIT_INFORMATION = std::mem::zeroed();
                info.BasicLimitInformation.LimitFlags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    handle,
                    JobObjectExtendedLimitInformation,
                    &info as *const _ as *const _,
                    std::mem::size_of_val(&info) as u32,
                ) == 0
                    || AssignProcessToJobObject(handle, child.as_raw_handle() as _) == 0
                {
                    let error = std::io::Error::last_os_error();
                    CloseHandle(handle);
                    kill_tree(child);
                    return Err(err(error));
                }
                Ok(Self { handle })
            }
        }
        #[cfg(not(windows))]
        {
            let _ = child;
            Ok(Self {})
        }
    }
}
impl Drop for ProcessJob {
    fn drop(&mut self) {
        #[cfg(windows)]
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.handle);
        }
    }
}
pub struct Output {
    pub code: i32,
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
}
pub fn capture(mut cmd: Command, input: Option<&[u8]>, timeout: Duration) -> R<Output> {
    let mut child = cmd
        .stdin(if input.is_some() {
            Stdio::piped()
        } else {
            Stdio::null()
        })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(err)?;
    let job = ProcessJob::attach(&mut child)?;
    let stdout = child.stdout.take().unwrap();
    let stderr = child.stderr.take().unwrap();
    let read = |p: Box<dyn Read + Send>| {
        thread::spawn(move || {
            let mut out = Vec::new();
            let _ = p.take(8 * 1024 * 1024 + 1).read_to_end(&mut out);
            out
        })
    };
    let a = read(Box::new(stdout));
    let b = read(Box::new(stderr));
    if let Some(bytes) = input {
        let data = bytes.to_vec();
        let mut stdin = child.stdin.take().unwrap();
        thread::spawn(move || {
            let _ = stdin.write_all(&data);
        });
    }
    let started = Instant::now();
    let status = loop {
        match child.try_wait() {
            Ok(Some(s)) => break Ok(s.code().unwrap_or(-1)),
            Ok(None) => {}
            Err(e) => break Err(err(e)),
        }
        if started.elapsed() > timeout {
            break Err("Tiến trình quá thời gian chờ.".into());
        }
        thread::sleep(Duration::from_millis(20));
    };
    if status.is_err() {
        kill_tree(&mut child);
    }
    drop(job);
    let stdout = a.join().unwrap_or_default();
    let stderr = b.join().unwrap_or_default();
    if stdout.len() > 8 * 1024 * 1024 || stderr.len() > 8 * 1024 * 1024 {
        return Err("Phản hồi tiến trình quá lớn.".into());
    }
    Ok(Output {
        code: status?,
        stdout,
        stderr,
    })
}
pub fn atomic_write(path: &Path, data: &[u8]) -> R<()> {
    let parent = path.parent().ok_or("Đường dẫn không hợp lệ.")?;
    fs::create_dir_all(parent).map_err(err)?;
    let mut f = tempfile::NamedTempFile::new_in(parent).map_err(err)?;
    f.write_all(data).map_err(err)?;
    f.as_file().sync_all().map_err(err)?;
    f.persist(path).map_err(err)?;
    Ok(())
}
pub fn export_file(base: &Path, path: &Path, data: &str) -> R<()> {
    let parent =
        fs::canonicalize(path.parent().ok_or("Đường dẫn xuất không hợp lệ.")?).map_err(err)?;
    let name = path
        .file_name()
        .ok_or("Tên tệp không hợp lệ.")?
        .to_string_lossy()
        .to_lowercase();
    if parent == fs::canonicalize(base).map_err(err)?
        && (name.contains("sqlite")
            || [
                "settings.json",
                "theme.txt",
                "lead_worker.txt",
                "room.json",
                "accounts.json",
                "spark.json",
            ]
            .contains(&name.as_str()))
    {
        return Err("Chọn tệp khác với dữ liệu ứng dụng Relay.".into());
    }
    atomic_write(path, data.as_bytes())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn unicode_short_never_splits_bytes() {
        let s = "tiếng Việt 🦀".repeat(30);
        assert_eq!(short(&s, 60).chars().count(), 60);
    }
    #[test]
    fn credentials_redacted_before_clipping() {
        let s="password=supersecret123 token=abcdefghijk Bearer abcdefghijk12345 sk-abcdefghijklmnopqrstuvwxyz";
        let out = redact(s);
        for secret in ["supersecret", "abcdefghijk", "abcdefghijklmnopqrstuvwxyz"] {
            assert!(!out.contains(secret));
        }
    }
    #[test]
    fn direct_environment_excludes_project_and_keys() {
        let e = environment(true);
        assert!(e.keys().all(|k| !k.to_uppercase().starts_with("CODEX_")));
        assert!(!e.contains_key("META_MODEL_API_KEY"));
        assert!(!e.contains_key("GIT_DIR"));
    }
    #[cfg(windows)]
    #[test]
    fn process_job_terminates_a_grandchild_after_parent_exit() {
        use std::io::{BufRead, BufReader};
        let mut command = command("powershell.exe");
        command.args(["-NoProfile","-NonInteractive","-Command","$child=Start-Process -FilePath $env:ComSpec -ArgumentList '/c ping -n 60 127.0.0.1 >nul' -WindowStyle Hidden -PassThru; [Console]::WriteLine($child.Id); Start-Sleep -Milliseconds 800"]).stdout(Stdio::piped()).stderr(Stdio::null());
        let mut child = command.spawn().unwrap();
        let job = ProcessJob::attach(&mut child).unwrap();
        let mut output = String::new();
        BufReader::new(child.stdout.take().unwrap())
            .read_line(&mut output)
            .unwrap();
        let id = output.trim().parse::<u32>().unwrap();
        child.wait().unwrap();
        drop(job);
        let start = Instant::now();
        loop {
            use windows_sys::Win32::{
                Foundation::CloseHandle,
                System::Threading::{
                    GetExitCodeProcess, OpenProcess, PROCESS_QUERY_LIMITED_INFORMATION,
                },
            };
            let alive = unsafe {
                let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, id);
                if handle.is_null() {
                    false
                } else {
                    let mut code = 0;
                    let active = GetExitCodeProcess(handle, &mut code) != 0 && code == 259;
                    CloseHandle(handle);
                    active
                }
            };
            if !alive {
                break;
            }
            assert!(start.elapsed() < Duration::from_secs(3));
            thread::sleep(Duration::from_millis(30));
        }
    }
}
