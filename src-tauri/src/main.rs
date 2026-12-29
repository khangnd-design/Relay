#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod accounts;
mod app;
mod codex_auth;
mod diagnostics;
mod git;
mod muse;
mod muse_bridge;
mod providers;
mod room;
mod skill_scoring;
mod skills;
mod spark;
mod storage;
mod util;
mod workflow;

use app::App;
use serde_json::{json, Value};
use std::{
    path::PathBuf,
    sync::{atomic::Ordering, Arc},
};
use tauri::{Manager, State};

struct Host {
    hidden: bool,
    report: Option<PathBuf>,
}

#[tauri::command]
async fn request(
    action: String,
    payload: Value,
    state: State<'_, Arc<App>>,
) -> Result<Value, String> {
    let app = state.inner().clone();
    Ok(
        match tauri::async_runtime::spawn_blocking(move || {
            std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
                app.dispatch(&action, &payload)
            }))
        })
        .await
        {
            Ok(Ok(Ok(data))) => json!({"ok": true, "data": data}),
            Ok(Ok(Err(error))) => {
                json!({"ok": false, "error": util::short(&util::redact(&error), 900)})
            }
            _ => json!({"ok": false, "error": "Lỗi nội bộ. Dữ liệu đã lưu được giữ lại."}),
        },
    )
}

#[tauri::command]
fn poll(state: State<'_, Arc<App>>) -> Vec<Value> {
    state.poll()
}

#[tauri::command]
fn set_chrome(
    theme: String,
    window: tauri::WebviewWindow,
    host: State<'_, Host>,
) -> Result<bool, String> {
    let native = match theme.as_str() {
        "dark" => tauri::Theme::Dark,
        "light" => tauri::Theme::Light,
        _ => return Err("Giao diện không hợp lệ.".into()),
    };
    window.set_theme(Some(native)).map_err(util::err)?;
    if !host.hidden {
        window.show().map_err(util::err)?;
    }
    Ok(true)
}

#[tauri::command]
async fn shutdown(handle: tauri::AppHandle, state: State<'_, Arc<App>>) -> Result<(), String> {
    let app = state.inner().clone();
    app.exiting.store(true, Ordering::SeqCst);
    let _ = tauri::async_runtime::spawn_blocking(move || app.join()).await;
    handle.exit(0);
    Ok(())
}

#[tauri::command]
fn self_test_report(
    report: Value,
    handle: tauri::AppHandle,
    state: State<'_, Arc<App>>,
    host: State<'_, Host>,
) -> Result<(), String> {
    if !state.fixture {
        return Err("Chỉ dùng trong phiên kiểm thử riêng.".into());
    }
    let path = host.report.as_ref().ok_or("Thiếu tệp báo cáo kiểm thử.")?;
    util::atomic_write(
        path,
        &serde_json::to_vec_pretty(&report).map_err(util::err)?,
    )?;
    state.exiting.store(true, Ordering::SeqCst);
    handle.exit(if report["ok"] == true { 0 } else { 1 });
    Ok(())
}

#[cfg(windows)]
struct Instance(windows_sys::Win32::Foundation::HANDLE);
#[cfg(windows)]
impl Instance {
    fn acquire() -> Option<Self> {
        use windows_sys::Win32::{
            Foundation::{CloseHandle, GetLastError, ERROR_ALREADY_EXISTS},
            System::Threading::CreateMutexW,
        };
        let name: Vec<u16> = "Local\\RelayAI.Windows.App.v1\0".encode_utf16().collect();
        unsafe {
            let handle = CreateMutexW(std::ptr::null(), 0, name.as_ptr());
            if handle.is_null() {
                return None;
            }
            if GetLastError() == ERROR_ALREADY_EXISTS {
                CloseHandle(handle);
                return None;
            }
            Some(Self(handle))
        }
    }
}
#[cfg(windows)]
impl Drop for Instance {
    fn drop(&mut self) {
        unsafe {
            windows_sys::Win32::Foundation::CloseHandle(self.0);
        }
    }
}

fn run() -> Result<(), String> {
    let args: Vec<String> = std::env::args().collect();
    let has = |flag: &str| args.iter().any(|s| s == flag);
    let value = |flag: &str| {
        args.iter()
            .position(|s| s == flag)
            .and_then(|i| args.get(i + 1))
            .cloned()
    };
    let fixture = has("--self-test");
    let custom = value("--data-dir");
    let isolated_webview = fixture || custom.is_some();
    let temp = if fixture && custom.is_none() {
        Some(tempfile::tempdir().map_err(util::err)?)
    } else {
        None
    };
    let base = if let Some(path) = custom {
        PathBuf::from(path)
    } else if let Some(temp) = &temp {
        temp.path().to_path_buf()
    } else {
        PathBuf::from(std::env::var("LOCALAPPDATA").map_err(util::err)?).join("RelayAI")
    };
    if !base.is_absolute() {
        return Err("Thư mục dữ liệu phải là đường dẫn tuyệt đối.".into());
    }
    #[cfg(windows)]
    let _instance = if fixture || has("--data-dir") {
        None
    } else {
        match Instance::acquire() {
            Some(lock) => Some(lock),
            None => return Ok(()),
        }
    };
    std::fs::create_dir_all(&base).map_err(util::err)?;
    let report = if fixture {
        Some(PathBuf::from(value("--self-test-report").unwrap_or_else(
            || base.join("self-test.json").to_string_lossy().into(),
        )))
    } else {
        None
    };
    if fixture {
        let project = base.join("fixture-project");
        std::fs::create_dir_all(&project).map_err(util::err)?;
        let mut init = util::command("git");
        init.args(["init", "--quiet"]).current_dir(&project);
        if util::capture(init, None, std::time::Duration::from_secs(15))?.code != 0 {
            return Err("git init fixture thất bại.".into());
        }
        let mut commit = util::command("git");
        commit
            .args([
                "-c",
                "user.name=Relay Fixture",
                "-c",
                "user.email=fixture@localhost",
                "commit",
                "--quiet",
                "--allow-empty",
                "-m",
                "fixture",
            ])
            .current_dir(&project);
        if util::capture(commit, None, std::time::Duration::from_secs(15))?.code != 0 {
            return Err("git commit fixture thất bại.".into());
        }
    }
    let key = if fixture {
        String::new()
    } else {
        std::env::var("META_MODEL_API_KEY").unwrap_or_default()
    };
    std::env::remove_var("META_MODEL_API_KEY");
    let runtime = App::new(base.clone(), fixture, !has("--no-quota-refresh"), key)?;
    let runtime_for_close = runtime.clone();
    tauri::Builder::default()
        .manage(runtime)
        .manage(Host {
            hidden: fixture || has("--hidden"),
            report: report.clone(),
        })
        .invoke_handler(tauri::generate_handler![
            request,
            poll,
            set_chrome,
            shutdown,
            self_test_report
        ])
        .on_page_load(move |webview, payload| {
            if fixture && payload.event() == tauri::webview::PageLoadEvent::Finished {
                let _ = webview.eval(include_str!("self_test.js"));
            }
        })
        .on_window_event(move |window, event| {
            if let tauri::WindowEvent::CloseRequested { api, .. } = event {
                if window.label() == "main" && !runtime_for_close.exiting.load(Ordering::SeqCst) {
                    api.prevent_close();
                    if let Some(webview) = window.get_webview_window("main") {
                        let _ = webview.eval("window.relayClose && window.relayClose()");
                    }
                }
            }
        })
        .setup(move |host| {
            if !fixture {
                muse_bridge::init(
                    host.handle().clone(),
                    base.clone(),
                    host.state::<Arc<App>>().exiting.clone(),
                );
            }
            let config = host
                .config()
                .app
                .windows
                .first()
                .ok_or("Missing main window configuration")?;
            let mut builder = tauri::WebviewWindowBuilder::from_config(host, config)?
                .on_navigation(|url| {
                    url.as_str() == "about:blank" || local_navigation(url.scheme(), url.host_str())
                });
            if isolated_webview {
                builder = builder.data_directory(base.join("webview"));
            }
            builder.build()?;
            if let Some(path) = report.clone() {
                let handle = host.handle().clone();
                let runtime = host.state::<Arc<App>>().inner().clone();
                std::thread::spawn(move || {
                    std::thread::sleep(std::time::Duration::from_secs(90));
                    if !runtime.exiting.swap(true, Ordering::SeqCst) {
                        let _ = util::atomic_write(
                            &path,
                            br#"{"ok":false,"error":"UI self-test timed out"}"#,
                        );
                        handle.exit(1);
                    }
                });
            }
            Ok(())
        })
        .run(tauri::generate_context!())
        .map_err(util::err)?;
    Ok(())
}

fn local_navigation(scheme: &str, host: Option<&str>) -> bool {
    (scheme == "tauri" && host == Some("localhost"))
        || (["http", "https"].contains(&scheme) && host == Some("tauri.localhost"))
}

fn main() {
    if let Err(error) = run() {
        let directory = PathBuf::from(std::env::var("LOCALAPPDATA").unwrap_or_else(|_| ".".into()))
            .join("RelayAI");
        let _ = util::atomic_write(
            &directory.join("startup-error.txt"),
            util::redact(&error).as_bytes(),
        );
        eprintln!("Relay startup failed: {error}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod host_tests {
    use super::*;
    #[test]
    fn remote_navigation_is_blocked() {
        assert!(local_navigation("http", Some("tauri.localhost")));
        assert!(local_navigation("tauri", Some("localhost")));
        for (scheme, host) in [
            ("https", Some("example.com")),
            ("http", Some("localhost")),
            ("http", Some("tauri.localhost.example.com")),
            ("file", None),
            ("javascript", None),
        ] {
            assert!(!local_navigation(scheme, host));
        }
    }
}
