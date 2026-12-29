use crate::util::{err, required, R};
use serde_json::{json, Value};
use std::{
    io::Read,
    sync::{
        atomic::{AtomicBool, Ordering},
        mpsc, Arc,
    },
    thread,
    time::{Duration, Instant},
};
pub const MODEL: &str = "muse-spark-1.3";
pub fn request(
    url: &str,
    body: Option<Value>,
    key: Option<String>,
    cancel: Arc<AtomicBool>,
    timeout: u64,
    max_bytes: u64,
) -> R<Value> {
    if cancel.load(Ordering::SeqCst) {
        return Err("Đã ngừng chờ. Nếu đã gửi, dịch vụ có thể vẫn xử lý yêu cầu.".into());
    }
    let url = url.to_string();
    let stop = cancel.clone();
    let (tx, rx) = mpsc::sync_channel(1);
    thread::spawn(move || {
        let result = (|| {
            let client = reqwest::blocking::Client::builder()
                .no_proxy()
                .redirect(reqwest::redirect::Policy::none())
                .retry(reqwest::retry::never())
                .connect_timeout(Duration::from_secs(3))
                .timeout(Duration::from_secs(timeout))
                .build()
                .map_err(err)?;
            let mut req = if let Some(body) = body {
                client.post(&url).header("x-muse-thread", "new").json(&body)
            } else {
                client.get(&url)
            }
            .header("Accept", "application/json")
            .header("Connection", "close");
            if let Some(key) = key {
                req = req.bearer_auth(key);
            }
            if stop.load(Ordering::SeqCst) {
                return Err("Đã ngừng chờ dịch vụ.".into());
            }
            let response=req.send().map_err(|_|"Không kết nối được dịch vụ. Kiểm tra cửa sổ Muse và kết nối mạng trước khi gửi lại.".to_string())?;
            let status = response.status().as_u16();
            let is_json = response
                .headers()
                .get("content-type")
                .and_then(|h| h.to_str().ok())
                .is_some_and(|s| {
                    s.split(';')
                        .next()
                        .is_some_and(|s| s.trim() == "application/json")
                });
            let mut raw = Vec::new();
            response
                .take(max_bytes + 1)
                .read_to_end(&mut raw)
                .map_err(|_| "Mất kết nối khi đọc phản hồi.".to_string())?;
            if raw.len() as u64 > max_bytes {
                return Err("Phản hồi dịch vụ quá lớn.".into());
            }
            if !is_json {
                return Err(format!(
                    "Dịch vụ trả HTTP {status} với định dạng không hợp lệ."
                ));
            }
            let data: Value = serde_json::from_slice(&raw)
                .map_err(|_| "Phản hồi JSON không hợp lệ.".to_string())?;
            if !data.is_object() {
                return Err("Phản hồi dịch vụ không hợp lệ.".into());
            }
            Ok(json!({"status":status,"data":data}))
        })();
        let _ = tx.send(result);
    });
    let start = Instant::now();
    loop {
        if cancel.load(Ordering::SeqCst) {
            return Err("Đã ngừng chờ. Nếu đã gửi, dịch vụ có thể vẫn xử lý yêu cầu.".into());
        }
        if start.elapsed() > Duration::from_secs(timeout + 1) {
            return Err("Hết thời gian chờ. Kiểm tra dịch vụ trước khi gửi lại.".into());
        }
        match rx.recv_timeout(Duration::from_millis(50)) {
            Ok(v) => return v,
            Err(mpsc::RecvTimeoutError::Disconnected) => {
                return Err("Kết nối dịch vụ đã đóng.".into())
            }
            Err(mpsc::RecvTimeoutError::Timeout) => {}
        }
    }
}
fn bridge(body: Option<Value>, cancel: Arc<AtomicBool>, timeout: u64) -> R<Value> {
    let send = body.is_some();
    let url = if send {
        "http://127.0.0.1:8787/v1/chat/completions"
    } else {
        "http://127.0.0.1:8787/health"
    };
    let v = request(url, body, None, cancel, timeout, 1024 * 1024)?;
    if v["status"] != 200 {
        return Err(format!(
            "Muse MCP trả HTTP {}. Đã dừng, không tự thử lại.",
            v["status"]
        ));
    }
    if !v["data"]["error"].is_null() && v["data"]["error"] != false {
        return Err("Phản hồi Muse MCP không hợp lệ.".into());
    }
    Ok(v["data"].clone())
}
#[derive(Debug, PartialEq, Eq)]
pub enum Health {
    Ready,
    Unsupported,
    BrowserClosed,
    LoginRequired,
    ComposerUnavailable,
    Unknown,
}

pub fn health_for_profile(
    label: &str,
    profile_dir: &std::path::Path,
    title_suffix: &str,
    cancel: Arc<AtomicBool>,
    timeout: u64,
) -> R<Health> {
    if crate::muse_bridge::window_open_for(label) {
        return crate::muse_bridge::health_for(label, profile_dir, title_suffix, cancel, false);
    }
    if label == crate::muse_bridge::WINDOW_LABEL {
        match bridge(None, cancel, timeout) {
            Ok(v) => return Ok(parse_health(&v)),
            Err(_) if crate::muse_bridge::available() => return Ok(Health::BrowserClosed),
            Err(e) => return Err(e),
        }
    }
    if crate::muse_bridge::available() {
        return Ok(Health::BrowserClosed);
    }
    Err("Cửa sổ Muse Web chưa mở.".into())
}

pub fn health(cancel: Arc<AtomicBool>, timeout: u64) -> R<Health> {
    if crate::muse_bridge::window_open() {
        return crate::muse_bridge::health(cancel, false);
    }
    match bridge(None, cancel, timeout) {
        Ok(v) => Ok(parse_health(&v)),
        Err(_) if crate::muse_bridge::available() => Ok(Health::BrowserClosed),
        Err(e) => Err(e),
    }
}

fn parse_health(v: &Value) -> Health {
    if v["ok"] != true
        || v["models"]
            .as_array()
            .is_none_or(|a| !a.contains(&json!(MODEL)))
    {
        return Health::Unsupported;
    }
    if v["browserRunning"] == false {
        return Health::BrowserClosed;
    }
    if v["loggedIn"] == false {
        return Health::LoginRequired;
    }
    if v["loggedIn"] != true {
        return Health::Unknown;
    }
    if v["composerReady"] == false {
        return Health::ComposerUnavailable;
    }
    Health::Ready
}

pub fn status_for_profile(
    label: &str,
    profile_dir: &std::path::Path,
    title_suffix: &str,
    cancel: Arc<AtomicBool>,
) -> R<Value> {
    match health_for_profile(label, profile_dir, title_suffix, cancel, 20)? {
        Health::Ready => {
            let endpoint = if crate::muse_bridge::window_open_for(label) {
                "https://muse.ai/ (tích hợp)"
            } else {
                "http://127.0.0.1:8787/v1"
            };
            Ok(json!({"model":MODEL,"endpoint":endpoint}))
        }
        Health::Unsupported => Err("Dịch vụ cục bộ không báo hỗ trợ Muse Spark 1.3.".into()),
        Health::BrowserClosed => Err(
            "Cửa sổ Muse Web chưa mở. Bấm 'Đăng nhập Muse' ở cột Điều phối hoặc mục Tài khoản để mở https://muse.ai/ và đăng nhập."
                .into(),
        ),
        Health::LoginRequired | Health::Unknown => Err(
            "Hãy đăng nhập Muse trong cửa sổ Muse Web (https://muse.ai/) rồi kiểm tra lại.".into(),
        ),
        Health::ComposerUnavailable => Err(
            "Ô nhập chat Muse Web chưa sẵn sàng. Kiểm tra cửa sổ Muse Web rồi thử lại.".into(),
        ),
    }
}
pub fn status(cancel: Arc<AtomicBool>) -> R<Value> {
    match health(cancel, 20)? {
        Health::Ready => {
            let endpoint = if crate::muse_bridge::window_open() {
                "https://muse.ai/ (tích hợp)"
            } else {
                "http://127.0.0.1:8787/v1"
            };
            Ok(json!({"model":MODEL,"endpoint":endpoint}))
        }
        Health::Unsupported => Err("Dịch vụ cục bộ không báo hỗ trợ Muse Spark 1.3.".into()),
        Health::BrowserClosed => Err(
            "Cửa sổ Muse Web chưa mở. Bấm 'Đăng nhập Muse' ở cột Điều phối để mở https://muse.ai/ và đăng nhập."
                .into(),
        ),
        Health::LoginRequired | Health::Unknown => Err(
            "Hãy đăng nhập Muse trong cửa sổ Muse Web (https://muse.ai/) rồi kiểm tra lại.".into(),
        ),
        Health::ComposerUnavailable => Err(
            "Ô nhập chat Muse Web chưa sẵn sàng. Kiểm tra cửa sổ Muse Web rồi thử lại.".into(),
        ),
    }
}
pub fn send_stream_for_profile(
    label: &str,
    profile_dir: &std::path::Path,
    title_suffix: &str,
    text: &str,
    cancel: Arc<AtomicBool>,
    on_chunk: Option<&dyn Fn(&str)>,
) -> R<String> {
    required(&json!({"text":text}), "text", 50000)?;
    if crate::muse_bridge::window_open_for(label) {
        return crate::muse_bridge::send_for(
            label,
            profile_dir,
            title_suffix,
            text,
            cancel,
            on_chunk,
        );
    }
    if label == crate::muse_bridge::WINDOW_LABEL {
        if let Ok(v) = bridge(None, cancel.clone(), 2) {
            if parse_health(&v) == Health::Ready {
                let res = bridge(
                    Some(
                        json!({"model":MODEL,"stream":false,"messages":[{"role":"user","content":text}]}),
                    ),
                    cancel,
                    250,
                )?;
                let reply = answer(&res)?;
                if let Some(cb) = on_chunk {
                    cb(&reply);
                }
                return Ok(reply);
            }
        }
    }
    if crate::muse_bridge::available() {
        return crate::muse_bridge::send_for(
            label,
            profile_dir,
            title_suffix,
            text,
            cancel,
            on_chunk,
        );
    }
    status_for_profile(label, profile_dir, title_suffix, cancel.clone())?;
    let v = bridge(
        Some(json!({"model":MODEL,"stream":false,"messages":[{"role":"user","content":text}]})),
        cancel,
        250,
    )?;
    let reply = answer(&v)?;
    if let Some(cb) = on_chunk {
        cb(&reply);
    }
    Ok(reply)
}
pub fn send_stream(
    text: &str,
    cancel: Arc<AtomicBool>,
    on_chunk: Option<&dyn Fn(&str)>,
) -> R<String> {
    required(&json!({"text":text}), "text", 50000)?;
    if crate::muse_bridge::window_open() {
        return crate::muse_bridge::send(text, cancel, on_chunk);
    }
    if let Ok(v) = bridge(None, cancel.clone(), 2) {
        if parse_health(&v) == Health::Ready {
            let res = bridge(
                Some(
                    json!({"model":MODEL,"stream":false,"messages":[{"role":"user","content":text}]}),
                ),
                cancel,
                250,
            )?;
            let reply = answer(&res)?;
            if let Some(cb) = on_chunk {
                cb(&reply);
            }
            return Ok(reply);
        }
    }
    if crate::muse_bridge::available() {
        return crate::muse_bridge::send(text, cancel, on_chunk);
    }
    status(cancel.clone())?;
    let v = bridge(
        Some(json!({"model":MODEL,"stream":false,"messages":[{"role":"user","content":text}]})),
        cancel,
        250,
    )?;
    let reply = answer(&v)?;
    if let Some(cb) = on_chunk {
        cb(&reply);
    }
    Ok(reply)
}
pub fn send(text: &str, cancel: Arc<AtomicBool>) -> R<String> {
    send_stream(text, cancel, None)
}
pub fn answer(v: &Value) -> R<String> {
    let choice = &v["choices"][0];
    let m = &choice["message"];
    let text = m["content"].as_str().ok_or("Muse không trả văn bản.")?;
    if choice["finish_reason"] != "stop"
        || m["role"] != "assistant"
        || m["tool_calls"].as_array().is_some_and(|a| !a.is_empty())
        || text.trim().is_empty()
        || text.chars().count() > 100000
        || v["timedOut"] == true
        || v["needsApproval"] == true
    {
        return Err("Phản hồi Muse MCP chưa hoàn tất hoặc không hợp lệ.".into());
    }
    Ok(text.into())
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn refuses_incomplete_or_tool_output() {
        for v in [
            json!({"choices":[{"finish_reason":"length","message":{"role":"assistant","content":"partial"}}]}),
            json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"x","tool_calls":[{}]}}]}),
        ] {
            assert!(answer(&v).is_err());
        }
    }
    #[test]
    fn valid_answer_and_cancel_before_connection() {
        assert_eq!(answer(&json!({"choices":[{"finish_reason":"stop","message":{"role":"assistant","content":"hello"}}]})).unwrap(),"hello");
        assert!(status(Arc::new(AtomicBool::new(true))).is_err());
    }
    #[test]
    fn http_never_follows_redirect() {
        use std::io::Write;
        use std::net::TcpListener;
        let server = TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}", server.local_addr().unwrap());
        thread::spawn(move || {
            let (mut stream, _) = server.accept().unwrap();
            let mut b = [0; 2048];
            let _ = stream.read(&mut b);
            stream.write_all(b"HTTP/1.1 302 Found\r\nLocation: http://127.0.0.1:1\r\nContent-Type: application/json\r\nContent-Length: 2\r\nConnection: close\r\n\r\n{}").unwrap();
        });
        let v = request(&url, None, None, Arc::new(AtomicBool::new(false)), 2, 1024).unwrap();
        assert_eq!(v["status"], 302);
    }
}
