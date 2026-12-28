# Relay cho Windows

**Relay** là ứng dụng Windows desktop tập trung vào **hai năng lực cốt lõi**:
1. **AI Router tự chuyển model giữ nguyên ngữ cảnh**: tự động chuyển giữa **Gemini (`gemini-4-neon-medium`) → Codex → Claude → Muse Spark API (tùy chọn trả phí)** khi hết hạn mức mà vẫn giữ lịch sử, mục tiêu, ghi chú, trạng thái Git và không chuyển giữa chừng khi công cụ chưa hoàn tất.
2. **Orchestrator luôn bật khi mở dự án (`Neon → Muse ↔ Codex → Neon`)**: mở thư mục dự án là Orchestrator bật sẵn; sau một lần xác nhận, **Neon** lập kế hoạch, **Muse** (qua Muse Bridge) và **Codex** tự động phối hợp thực hiện & phản biện sửa lỗi cho nhau, rồi **Neon** kiểm tra trước khi bạn duyệt.

**Skill tự động theo ngữ cảnh** luôn bật trong cả Chat lẫn Orchestrator. Màn hình Muse Web copy-paste thủ công đã được loại bỏ để giữ luồng làm việc gọn và tự động.

## Khung làm việc

- **Thanh bên trái**: tạo **Hội thoại mới** (`Ctrl+Shift+N`), **Tìm kiếm** (`Ctrl+K`), **Chat trực tiếp**, **Kế hoạch** (`Ctrl+J`, hiện khi mở dự án), danh sách hội thoại & dự án gần đây, **Hạn mức** và **Cài đặt**. Nhấn **Ctrl+B** để thu gọn.
- **Bảng Điều phối** (`Ctrl+I`, góc trên bên phải): hiển thị tiến độ kế hoạch (khi mở dự án), thứ tự model, công tắc **Tự chuyển model**, trạng thái **Skill tự động (Luôn bật)**, **Lead / Worker**, dung lượng ngữ cảnh và kiểm tra kết nối **Muse Bridge**.
- **Khung soạn thảo**: gắn thư mục dự án, chọn chế độ thực thi (**Cục bộ · Sửa tệp**, **Cục bộ · Chỉ đọc**, **Git Worktree**), gõ `/` cho lệnh nhanh (`/new`, `/compact`, `/lead`, `/readonly`, `/worktree`, `/skills`, `/orchestrator`), gõ `@` để nhắc tệp hoặc skill, chọn hồ sơ nhanh (**Turbo**, **Cân bằng**, **Thủ công**, **Chỉ đọc**).

## Chat trực tiếp & định tuyến tự động

- Chat trực tiếp lưu riêng tại `%LOCALAPPDATA%\RelayAI\direct_chat.sqlite3`; các dự án dùng `history.sqlite3` (hỗ trợ nhiều hội thoại độc lập).
- Luồng **Tự động** ưu tiên **Gemini (`gemini-4-neon-medium`) → Codex → Claude → Muse Spark API (tùy chọn)**. Hỗ trợ xoay nhanh 17 model Gemini (`Ctrl+Shift+G`), chế độ **Lead / Worker** (`gemini-4-neon-high` cho lượt đầu/sâu, `gemini-4-neon-medium` cho lượt thường), nén ngữ cảnh `/compact`, và **Circuit Breaker + Telemetry**.
- **Skill tự động (luôn bật)**: tự đọc frontmatter (`description`, `triggers`, `keywords`, `tags`, `context`, `when`, `globs`) trong `~/.gemini/config/skills`, `.agent/skills`, `.agents/skills` và tự nạp tối đa 2 skill an toàn khớp ngữ cảnh (kèm bộ lọc `_RISK` chặn skill rủi ro như publish/deploy/xóa).

## Orchestrator (`Neon` → `Muse ↔ Codex` → `Neon`)

1. Mở một dự án là **Orchestrator** tự động bật (có thể chuyển qua lại với **Hội thoại** của dự án bất cứ lúc nào).
2. Chọn **Mẫu quy trình** hoặc nhập mục tiêu, chọn **Neon High / Medium**, rồi bấm **Lập kế hoạch & Tự thực hiện**.
3. Sau **1 lần xác nhận**, Relay tự động chạy tuần tự:
   - **Neon** lập kế hoạch & chia đầu việc.
   - **Muse** (qua **Muse Bridge** `127.0.0.1:8787`) và **Codex** tự động đồng luyện (`Đề xuất → Thực thi → Phản biện → Tinh chỉnh`), hỗ trợ **Git Worktree cách ly**, **Stall Inspector**, **Human Gate** (`[CẦN NGƯỜI DÙNG]`), và **Dự phòng CLI** (`Codex → Claude → Gemini` chỉ khi hết hạn mức).
   - **Neon** kiểm tra kết quả theo tiêu chí và trình bạn **Duyệt** hoặc **Làm lại**.
4. Nếu gặp lỗi 429/503, hết hạn mức hoặc mất kết nối Bridge, Relay dừng ngay và giữ nguyên tiến độ, không retry lặp vô hạn.

## Kết nối dịch vụ

- **Gemini & Claude**: dùng Antigravity CLI chính thức (`agy`, kiểm tra bằng `agy models`).
- **Codex**: dùng phiên ChatGPT của Codex CLI (`codex login status`).
- **Muse Bridge (cho Orchestrator)**: dùng cầu nối cục bộ [Muse-Chat-MCP](https://github.com/duclm1x1/Muse-Chat-MCP) lắng nghe tại `127.0.0.1:8787`. Kiểm tra kết nối bằng nút **Muse Bridge** trong bảng Điều phối hoặc:
  ```powershell
  .\scripts\Verify-MuseLive.ps1
  .\scripts\Verify-MuseLive.ps1 -SendTest
  ```
- **Muse Spark API (tùy chọn trả phí, mặc định tắt)**: đặt biến môi trường `META_MODEL_API_KEY`, mở lại Relay và cấu hình ngân sách tại **Cài đặt → Muse Spark API**.

## Kiểm thử và đóng gói

Yêu cầu Windows 10/11 với Microsoft Edge WebView2 Runtime và Python 3.11 khi dựng từ mã nguồn:

```powershell
python -m venv .venv
.\.venv\Scripts\python.exe -m pip install -r requirements.txt
.\.venv\Scripts\python.exe -B -X utf8 -m unittest discover -v -f
.\.venv\Scripts\python.exe -B -X utf8 smoke_ui.py
.\.venv\Scripts\python.exe -B -X utf8 relay.py --self-test
.\build.ps1 -Python .\.venv\Scripts\python.exe
.\dist\Verify-Relay.ps1
```

`build.ps1` tự đóng gói `dist\Relay.exe`, `dist\Relay-source.zip` (45 tệp nguồn allowlist) và cập nhật SHA-256 vào `dist\Verify-Relay.ps1`. Mã thoát `0` của `Verify-Relay.ps1` xác nhận khớp SHA-256 và self-test WebView2 đạt.
