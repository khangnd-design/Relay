use crate::{codex_auth, muse, providers, util};
use serde_json::{json, Value};
use std::{
    path::Path,
    sync::{atomic::AtomicBool, Arc},
    thread,
    time::Duration,
};

const CODEX: &str = "codex";
const AGY: &str = "antigravity";
const MUSE: &str = "muse";
const CODEX_READY: &str = "Đã xác minh tài khoản Codex.";
const CODEX_MODELS_AVAILABLE: &str =
    "Đã đọc danh sách model. Chọn Chạy thử model trong Kết nối Codex để kiểm tra /responses.";
const CODEX_LOGIN: &str =
    "Mở Codex và đăng nhập lại hoặc chạy codex login trong PowerShell, rồi kiểm tra lại.";
const CODEX_UNKNOWN: &str =
    "Kiểm tra mạng và trạng thái tài khoản trong ứng dụng Codex, rồi thử lại.";
const AGY_LOGIN: &str = "Mở Antigravity, đăng nhập rồi kiểm tra lại.";
const AGY_UNKNOWN: &str = "Kiểm tra mạng và chạy agy usage trong PowerShell để xem chi tiết.";
const MUSE_DOWN: &str = "Khởi động Muse Bridge trên máy tại cổng 8787, rồi kiểm tra lại.";

fn row(id: &str, state: &str, detail: &str) -> Value {
    json!({"id": id, "state": state, "detail": detail})
}

pub fn read(base: &Path, fixture: bool) -> Value {
    let rows = if fixture {
        [
            codex(base, true),
            row(AGY, "login_required", AGY_LOGIN),
            row(MUSE, "unreachable", MUSE_DOWN),
        ]
    } else {
        thread::scope(|scope| {
            let codex = scope.spawn(|| codex(base, false));
            let agy = scope.spawn(|| antigravity(base));
            let muse = probe_muse();
            [
                codex
                    .join()
                    .unwrap_or_else(|_| row(CODEX, "unknown", CODEX_UNKNOWN)),
                agy.join()
                    .unwrap_or_else(|_| row(AGY, "unknown", AGY_UNKNOWN)),
                muse,
            ]
        })
    };
    json!({"providers": rows})
}

fn authentication_required(message: &str) -> bool {
    let normalized = message.to_ascii_lowercase().replace(['_', '-'], " ");
    [
        "not logged in",
        "not authenticated",
        "unauthenticated",
        "unauthorized",
        "sign in",
        "log in",
        "login required",
        "authentication required",
        "authentication failed",
        "invalid credentials",
        "no credentials",
        "invalid grant",
        "token expired",
        "token has expired",
        "token could not be refreshed",
        "failed to refresh token",
        "http 401",
        "status 401",
        "status code 401",
    ]
    .iter()
    .any(|needle| normalized.contains(needle))
}

pub fn codex(base: &Path, fixture: bool) -> Value {
    let key = match codex_auth::load(base) {
        Ok(key) => key,
        Err(error) => return row(CODEX, "invalid_key", &error),
    };
    if fixture {
        return if key.is_some() {
            row(CODEX, "models_available", CODEX_MODELS_AVAILABLE)
        } else {
            row(CODEX, "ready", CODEX_READY)
        };
    }
    let Ok(exe) = providers::find_cli(CODEX) else {
        return row(
            CODEX,
            "missing",
            "Cài Codex hoặc thêm codex.exe vào PATH của Windows, rồi mở lại Relay.",
        );
    };
    if let Some(profile) = key {
        return api_status(
            muse::request(
                &format!("{}/models", profile.base_url),
                None,
                Some(profile.key),
                AtomicBool::new(false).into(),
                8,
                2_000_000,
            ),
            &profile.model,
        );
    }
    let mut cmd = util::command(&exe);
    cmd.current_dir(base).args(["login", "status"]);
    let Ok(out) = util::capture(cmd, None, Duration::from_secs(5)) else {
        return row(CODEX, "unknown", CODEX_UNKNOWN);
    };
    if out.code != 0 {
        return if auth_output(&out) {
            row(CODEX, "login_required", CODEX_LOGIN)
        } else {
            row(CODEX, "unknown", CODEX_UNKNOWN)
        };
    }
    codex_account(providers::codex_account_limits(
        &exe,
        base,
        None,
        Duration::from_secs(9),
    ))
}

pub fn codex_oauth_profile(profile_dir: &Path, fixture: bool) -> Value {
    if fixture {
        return row(CODEX, "ready", "Fixture tài khoản Codex OAuth sẵn sàng.");
    }
    let Ok(exe) = providers::find_cli(CODEX) else {
        return row(
            CODEX,
            "missing",
            "Cài Codex hoặc thêm codex.exe vào PATH của Windows.",
        );
    };
    let mut cmd = util::command(&exe);
    cmd.env("CODEX_HOME", profile_dir)
        .current_dir(profile_dir)
        .args(["login", "status"]);
    let Ok(out) = util::capture(cmd, None, Duration::from_secs(5)) else {
        return row(CODEX, "unknown", CODEX_UNKNOWN);
    };
    if out.code != 0 {
        return row(
            CODEX,
            "login_required",
            "Chưa đăng nhập tài khoản này. Bấm Đăng nhập để mở trình duyệt ChatGPT.",
        );
    }
    codex_account(providers::codex_account_limits(
        &exe,
        profile_dir,
        Some(profile_dir),
        Duration::from_secs(9),
    ))
}

pub fn claude_cli_profile(profile_dir: &Path, fixture: bool) -> Value {
    if fixture {
        return row("claude", "ready", "Fixture Claude Code CLI sẵn sàng.");
    }
    let Ok(exe) = providers::find_claude_cli() else {
        return row(
            "claude",
            "missing",
            "Chưa tìm thấy claude.exe (Claude Code CLI). Hãy cài Claude Code trước.",
        );
    };
    let mut cmd = util::command(&exe);
    cmd.env("CLAUDE_CONFIG_DIR", profile_dir)
        .current_dir(profile_dir)
        .args(["auth", "status"]);
    let Ok(out) = util::capture(cmd, None, Duration::from_secs(8)) else {
        return row(
            "claude",
            "unknown",
            "Không đọc được trạng thái Claude Code.",
        );
    };
    if let Ok(v) = serde_json::from_slice::<Value>(&out.stdout) {
        if v["loggedIn"] == true {
            let method = v["authMethod"].as_str().unwrap_or("oauth");
            let email = v["email"].as_str().unwrap_or("");
            let detail = if email.is_empty() {
                format!("Đã đăng nhập Claude Code ({method}).")
            } else {
                format!("Đã đăng nhập Claude Code ({email}).")
            };
            return row("claude", "ready", &detail);
        }
        return row(
            "claude",
            "login_required",
            "Chưa đăng nhập tài khoản Claude này. Bấm Đăng nhập để mở OAuth.",
        );
    }
    row(
        "claude",
        "login_required",
        "Chưa đăng nhập tài khoản Claude này.",
    )
}

pub fn gemini_api_profile(profile_dir: &Path, fixture: bool) -> Value {
    let key = match crate::accounts::load_gemini_key(profile_dir) {
        Ok(k) => k,
        Err(e) => return row("gemini", "invalid_key", &e),
    };
    if fixture {
        return row("gemini", "ready", "Fixture Gemini API key hợp lệ.");
    }
    let client = match reqwest::blocking::Client::builder()
        .no_proxy()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(8))
        .build()
    {
        Ok(c) => c,
        Err(_) => return row("gemini", "unknown", "Không tạo được kết nối kiểm tra."),
    };
    match client
        .get("https://generativelanguage.googleapis.com/v1beta/models")
        .header("x-goog-api-key", key)
        .send()
    {
        Ok(resp) if resp.status().as_u16() == 200 => {
            row("gemini", "ready", "Gemini API key hợp lệ và sẵn sàng.")
        }
        Ok(resp) if matches!(resp.status().as_u16(), 400 | 401 | 403) => row(
            "gemini",
            "invalid_key",
            "Google từ chối Gemini API key này. Kiểm tra lại khóa.",
        ),
        _ => row("gemini", "unknown", "Chưa kiểm tra được Gemini API key."),
    }
}

pub fn antigravity_status(base: &Path, fixture: bool) -> Value {
    if fixture {
        return row(AGY, "login_required", AGY_LOGIN);
    }
    antigravity(base)
}

pub fn muse_profile_status(
    label: &str,
    profile_dir: &Path,
    title_suffix: &str,
    fixture: bool,
) -> Value {
    if fixture {
        return row(MUSE, "unreachable", MUSE_DOWN);
    }
    use muse::Health;
    match muse::health_for_profile(
        label,
        profile_dir,
        title_suffix,
        AtomicBool::new(false).into(),
        5,
    ) {
        Ok(Health::Ready) => row(MUSE, "ready", "Cửa sổ Muse Web đã đăng nhập và sẵn sàng."),
        Ok(Health::LoginRequired) => row(
            MUSE,
            "login_required",
            "Đăng nhập tài khoản Muse trong cửa sổ Muse Web (https://muse.ai/), rồi kiểm tra lại.",
        ),
        Ok(Health::BrowserClosed) => row(
            MUSE,
            "unreachable",
            if profile_dir.exists() {
                "Đã có phiên lưu. Bấm Đăng nhập để mở cửa sổ hoặc nhắn thẳng để dùng."
            } else {
                "Chưa mở cửa sổ tài khoản này. Bấm Đăng nhập để mở https://muse.ai/."
            },
        ),
        Ok(Health::ComposerUnavailable) => row(
            MUSE,
            "unknown",
            "Mở trang chat Muse và đợi ô nhập tải xong.",
        ),
        _ => row(MUSE, "unknown", "Chưa xác minh được cửa sổ Muse Web."),
    }
}

fn api_status(result: util::R<Value>, model: &str) -> Value {
    match result {
        Ok(v) if v["status"] == 200 && v["data"]["data"].as_array().is_some_and(|rows| model.is_empty() || rows.iter().any(|row| row["id"] == model)) => row(
            CODEX, "models_available", CODEX_MODELS_AVAILABLE,
        ),
        Ok(v) if v["status"] == 200 && v["data"]["data"].is_array() => row(CODEX, "unknown", "Model đã chọn không có trong danh sách API. Kiểm tra tên model và quyền của key."),
        Ok(v) if v["status"] == 401 => row(CODEX, "invalid_key", "Nhà cung cấp từ chối API key. Kiểm tra URL và nhập key đúng dịch vụ."),
        Ok(v) if v["status"] == 403 => row(CODEX, "unknown", "Nhà cung cấp từ chối quyền đọc danh sách model. Kiểm tra quyền của key hoặc hỏi nhà cung cấp."),
        _ => row(CODEX, "unknown", "Chưa xác minh được API key. Kiểm tra mạng và thử lại."),
    }
}

pub fn probe_codex_api(base: &Path, fixture: bool, model: &str) -> Value {
    let profile = match codex_auth::load(base) {
        Ok(Some(profile)) => profile,
        Ok(None) => {
            return row(
                CODEX,
                "invalid_key",
                "Hãy lưu cấu hình API trước khi chạy thử.",
            )
        }
        Err(error) => return row(CODEX, "invalid_key", &error),
    };
    let result = if fixture {
        providers::ModelResult::new(
            "error",
            "unexpected status 403 Forbidden: 本站 OpenAI 模型仅支持最新官方交互式编程客户端使用，请升级客户端至最新版本后重试",
        )
    } else {
        providers::run_model(
            CODEX,
            model,
            "Reply with exactly OK.",
            None,
            providers::Execution {
                read_only: true,
                planning: false,
                probe: true,
                codex_api: Some((base, &profile)),
                ..providers::Execution::default()
            },
            Arc::new(AtomicBool::new(false)),
            Arc::new(|_, _| {}),
        )
    };
    api_probe_status(result)
}

fn api_probe_status(result: providers::ModelResult) -> Value {
    if result.state == "ok" {
        return row(CODEX, "ready", "Codex đã nhận phản hồi từ /responses.");
    }
    let message = result.message.to_ascii_lowercase();
    if message.contains("status 401") || message.contains("api key (401)") {
        return row(
            CODEX,
            "invalid_key",
            "Nhà cung cấp từ chối API key khi gọi /responses (401).",
        );
    }
    if message.contains("status 403") {
        let detail = if message.contains("官方交互式编程客户端")
            || message.contains("official interactive")
        {
            "Nhà cung cấp từ chối /responses (403) và yêu cầu ứng dụng lập trình tương tác chính thức bản mới nhất. Hỏi nhà cung cấp xem họ có hỗ trợ codex exec hay không."
        } else {
            "Nhà cung cấp từ chối /responses (403). Kiểm tra quyền chạy model của API key với nhà cung cấp."
        };
        return row(CODEX, "forbidden", detail);
    }
    row(
        CODEX,
        "unknown",
        &util::short(&util::redact(&result.message), 450),
    )
}

fn codex_account(result: util::R<Value>) -> Value {
    match result {
        Ok(data) if data["rateLimits"].is_object() || data["rateLimitsByLimitId"].is_object() => {
            row(CODEX, "ready", CODEX_READY)
        }
        Err(message) if authentication_required(&message) => {
            row(CODEX, "login_required", CODEX_LOGIN)
        }
        _ => row(CODEX, "unknown", CODEX_UNKNOWN),
    }
}

fn auth_output(out: &util::Output) -> bool {
    [&out.stdout, &out.stderr]
        .iter()
        .any(|bytes| authentication_required(&String::from_utf8_lossy(bytes)))
}

fn antigravity(base: &Path) -> Value {
    let Ok(exe) = providers::find_cli("gemini") else {
        return row(
            AGY,
            "missing",
            "Cài Antigravity CLI để có agy.exe trong PATH của Windows, rồi mở lại Relay.",
        );
    };
    let mut cmd = util::command(exe);
    cmd.current_dir(base).args(["usage", "--json"]);
    util::capture(cmd, None, Duration::from_secs(9)).map_or_else(
        |_| row(AGY, "unknown", AGY_UNKNOWN),
        |out| agy_account(&out),
    )
}

fn agy_account(out: &util::Output) -> Value {
    if out.code == 0
        && serde_json::from_slice::<Value>(&out.stdout)
            .is_ok_and(|v| v["status"] == "SUCCESS" && v["command"]["data"]["groups"].is_array())
    {
        row(
            AGY,
            "ready",
            "Đã xác minh tài khoản Antigravity cho Gemini và Claude.",
        )
    } else if auth_output(out) {
        row(AGY, "login_required", AGY_LOGIN)
    } else {
        row(AGY, "unknown", AGY_UNKNOWN)
    }
}

fn probe_muse() -> Value {
    use muse::Health;
    match muse::health(AtomicBool::new(false).into(), 5) {
        Ok(Health::Ready) => row(MUSE, "ready", "Bridge phản hồi và phiên Muse đã sẵn sàng."),
        Ok(Health::LoginRequired) => row(
            MUSE,
            "login_required",
            "Đăng nhập tài khoản Muse trong cửa sổ Muse Web (https://muse.ai/), rồi kiểm tra lại.",
        ),
        Ok(Health::BrowserClosed) => row(
            MUSE,
            "unreachable",
            "Bấm 'Đăng nhập Muse' để mở cửa sổ https://muse.ai/ và đăng nhập, rồi kiểm tra lại.",
        ),
        Ok(Health::ComposerUnavailable) => row(
            MUSE,
            "unknown",
            "Mở trang chat Muse trong cửa sổ Bridge và đợi ô nhập tải xong.",
        ),
        Ok(Health::Unsupported) => row(
            MUSE,
            "unknown",
            "Bridge chưa báo hỗ trợ Muse Spark 1.3. Kiểm tra bản Muse Bridge đang dùng.",
        ),
        Err(message)
            if message.starts_with("Không kết nối") || message.starts_with("Hết thời gian") =>
        {
            row(MUSE, "unreachable", MUSE_DOWN)
        }
        _ => row(
            MUSE,
            "unknown",
            "Bridge chưa trả thông tin hợp lệ. Kiểm tra cửa sổ Muse Bridge, rồi thử lại.",
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn api_key_diagnostics_distinguish_invalid_keys_from_permission_limits() {
        assert_eq!(
            api_status(
                Ok(json!({"status":200,"data":{"data":[{"id":"fixture-model"}]}})),
                "fixture-model"
            )["state"],
            "models_available"
        );
        assert_eq!(
            api_status(
                Ok(json!({"status":401,"data":{"error":"do not display secret"}})),
                ""
            )["state"],
            "invalid_key"
        );
        assert_eq!(
            api_status(Ok(json!({"status":403})), "")["state"],
            "unknown"
        );
        assert_eq!(
            api_status(
                Ok(json!({"status":200,"data":{"data":[{"id":"different"}]}})),
                "fixture-model"
            )["state"],
            "unknown"
        );
    }

    #[test]
    fn only_a_completed_codex_probe_marks_the_model_ready() {
        assert_eq!(
            api_probe_status(providers::ModelResult::new("ok", "OK"))["state"],
            "ready"
        );
        let refused = api_probe_status(providers::ModelResult::new(
            "error",
            "unexpected status 403 Forbidden: 本站 OpenAI 模型仅支持最新官方交互式编程客户端使用",
        ));
        assert_eq!(refused["state"], "forbidden");
        assert!(util::text(&refused, "detail").contains("codex exec"));
    }

    #[test]
    fn expired_codex_session_requires_login_even_after_local_status_succeeds() {
        let result = codex_account(Err("Your access token could not be refreshed. Please log out and sign in again. test-secret".into()));
        assert_eq!(result["state"], "login_required");
        assert!(!result.to_string().contains("test-secret"));
        assert_eq!(
            codex_account(Err("connection timed out".into()))["state"],
            "unknown"
        );
        assert_eq!(
            codex_account(Ok(json!({"rateLimits": {}})))["state"],
            "ready"
        );
    }

    #[test]
    fn agy_requires_authenticated_account_metadata_for_ready() {
        let mut out = util::Output {
            code: 0,
            stdout: br#"{"status":"SUCCESS","command":{"data":{"groups":[]}}}"#.to_vec(),
            stderr: vec![],
        };
        assert_eq!(agy_account(&out)["state"], "ready");
        out.code = 1;
        assert_eq!(agy_account(&out)["state"], "unknown");
        out.stdout.clear();
        out.stderr = b"not logged in".to_vec();
        assert_eq!(agy_account(&out)["state"], "login_required");
    }

    #[test]
    #[ignore = "reads live account metadata without a prompt"]
    fn live_provider_metadata_diagnostics() {
        let base = tempfile::tempdir().unwrap();
        let report = read(base.path(), false);
        println!("{report:#}");
        assert_eq!(report["providers"].as_array().unwrap().len(), 3);
    }
}
