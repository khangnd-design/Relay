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

pub fn health(cancel: Arc<AtomicBool>, timeout: u64) -> R<Health> {
    Ok(parse_health(&bridge(None, cancel, timeout)?))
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

pub fn status(cancel: Arc<AtomicBool>) -> R<Value> {
    match health(cancel, 20)? {
        Health::Ready => Ok(json!({"model":MODEL,"endpoint":"http://127.0.0.1:8787/v1"})),
        Health::Unsupported => Err("Dịch vụ cục bộ không báo hỗ trợ Muse Spark 1.3.".into()),
        Health::BrowserClosed => Err("Trình duyệt Muse Bridge chưa mở.".into()),
        Health::LoginRequired | Health::Unknown => {
            Err("Hãy đăng nhập Muse trong trình duyệt riêng của Muse Bridge.".into())
        }
        Health::ComposerUnavailable => Err("Ô nhập chat Muse chưa sẵn sàng.".into()),
    }
}
pub fn send(text: &str, cancel: Arc<AtomicBool>) -> R<String> {
    required(&json!({"text":text}), "text", 50000)?;
    status(cancel.clone())?;
    let v = bridge(
        Some(json!({"model":MODEL,"stream":false,"messages":[{"role":"user","content":text}]})),
        cancel,
        250,
    )?;
    answer(&v)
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
