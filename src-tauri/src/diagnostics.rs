use crate::{muse, providers, util};
use serde_json::{json, Value};
use std::{path::Path, sync::atomic::AtomicBool, thread, time::Duration};

const CODEX: &str = "codex";
const AGY: &str = "antigravity";
const MUSE: &str = "muse";
const CODEX_READY: &str = "Đã xác minh tài khoản Codex.";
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
            row(CODEX, "ready", CODEX_READY),
            row(AGY, "login_required", AGY_LOGIN),
            row(MUSE, "unreachable", MUSE_DOWN),
        ]
    } else {
        thread::scope(|scope| {
            let codex = scope.spawn(|| codex(base));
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

fn codex(base: &Path) -> Value {
    let Ok(exe) = providers::find_cli(CODEX) else {
        return row(
            CODEX,
            "missing",
            "Cài Codex hoặc thêm codex.exe vào PATH của Windows, rồi mở lại Relay.",
        );
    };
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
        Duration::from_secs(9),
    ))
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
            "Đăng nhập Muse trong cửa sổ trình duyệt của Bridge, rồi kiểm tra lại.",
        ),
        Ok(Health::BrowserClosed) => row(
            MUSE,
            "unreachable",
            "Mở cửa sổ trình duyệt của Muse Bridge, rồi kiểm tra lại.",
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
