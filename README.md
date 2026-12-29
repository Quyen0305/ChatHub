<p align="center">
  <img src="chathub-banner.png" alt="ChatHub colorful conversation logo and wordmark" width="100%">
</p>

# ChatHub

**One Windows inbox for your personal Messenger and Zalo conversations.**

ChatHub is an open-source, Windows-first desktop application for reading and replying to messages from multiple personal messaging accounts in one interface. It combines a Rust desktop UI with separate Messenger and Zalo connectors and local data handling.

**Latest release:** v1.2.2 · Hạ Long · **Platform:** Windows 10/11 x64 · **License:** AGPL-3.0-or-later · **Development:** Active, experimental connectors

[Download](#download) · [Tiếng Việt](#tiếng-việt) · [Build from source](#build-from-source) · [Contributing](#contributing) · [Privacy and security](#privacy-and-security)

> [!WARNING]
> ChatHub is an independent, unofficial project. It is not affiliated with, endorsed by, or officially supported by Meta or Zalo. Connectors depend on third-party protocols and may stop working or cause account restrictions when those services change. Use only accounts and data you are authorized to access. This prototype is not a replacement for the official clients or a production-ready messaging or backup tool.

## Why ChatHub?

Switching between messaging apps makes it harder to follow conversations spread across different services. ChatHub explores a unified desktop inbox that keeps the interface responsive, works with a local application rather than embedding the full web clients, and makes the handling of personal message data explicit.

The project provides a practical environment for improving desktop UI performance, connector reliability, message normalization, and privacy-conscious local data handling.

## Features

| Feature | Current status |
| --- | --- |
| Unified inbox | Messenger and Zalo conversations in one Windows interface |
| Conversation management | Recent-first list, search, filters, avatars when available, and date separators |
| Messaging | Read, reply, copy, forward, download available attachments and request recall of your own messages through the **•••** menu |
| History | Load recent and older messages on demand when supported |
| Media | Display selected incoming images, stickers, and reactions when available |
| Desktop interface | Hạ Long day and night views, adjustable transparency, welcome music and reduced motion in WebView2, with a native fallback |
| Voice/video and screen sharing | Draggable call controls and a compact view during screen sharing. Two-device calls are still unverified |
| Experimental history import | Zalo phone-history import and Messenger encrypted-history recovery, subject to account and protocol support |

Features vary by platform, account, and service availability. Outgoing attachments and complete history restoration are not guaranteed. Calling and screen sharing are still experimental.

## Download

**ChatHub v1.2.2 · Hạ Long** is a portable Windows x64 release. On v1.0.0, v1.1.0, v1.2.0 or v1.2.1, open **Cài đặt → Kiểm tra cập nhật → Tải bản mới → Cài và khởi động lại**. For earlier date-based builds, download the ZIP below.

- [Latest release and release notes](https://github.com/Quyen0305/ChatHub/releases/latest)
- [Download v1.2.2 Portable (ZIP)](https://github.com/Quyen0305/ChatHub/releases/download/v1.2.2/ChatHub-Portable-Windows-x64-v1.2.2.zip)
- [Matching v1.2.2 source archive (ZIP)](https://github.com/Quyen0305/ChatHub/releases/download/v1.2.2/ChatHub-Source-v1.2.2.zip)

Extract the **entire** portable ZIP into a writable folder, keep the `bin/` and `workers/` directories intact, and run `ChatHub.exe`.

ChatHub requires Windows 10/11 x64 with WebView2 Runtime. Windows N editions need the Media Feature Pack for calling. The portable package includes Node.js, FFmpeg and the VNG reader, so you can use it without installing Zalo PC. The release notes provide SHA-256 checksums for both archives.

## Build from source

Use the [v1.2.2 tag](https://github.com/Quyen0305/ChatHub/tree/v1.2.2) or the matching source archive above. The custom archive also includes the third-party Zalo backup reader and dependency notices.

### Requirements

- Windows with Microsoft Edge WebView2 Runtime, and Edge or Chrome for the Messenger sign-in flow
- Rust with the MSVC toolchain and Windows SDK / C++ build tools
- Go, using the version specified in [`workers/messenger/go.mod`](workers/messenger/go.mod)
- GCC for building the SQLite dependency and `windres` for the Windows icon
- Node.js 24+ and npm

When building from a Git checkout, a compatible Zalo PC installation may be needed for native Zalo and experimental history-import tests.

### Build and run

Open PowerShell and run:

```powershell
git clone https://github.com/Quyen0305/ChatHub.git
cd ChatHub
.\build.ps1
.\ChatHub.exe
```

Do not ignore build or test errors. The build script uses the publicly pinned Messenger dependency; the original developer's local research folder is not required.

## Getting started

1. Launch ChatHub and choose the messaging account you want to connect.
2. Follow the platform's normal sign-in or verification prompts. Complete any required identity verification using the provided sign-in flow. For Zalo, confirm the connection on your own phone when prompted.
3. Select a conversation in the unified list. Read recent messages, scroll upward for older messages when supported, or compose a text reply.
4. Click **Send** to send a message. ChatHub does not send test messages, auto-reply, or access other browser profiles automatically.
5. On a second computer, sign in to Messenger separately. Keep the session and device files local to each computer. In Settings, **Thử lại** retries a saved session and **Đăng nhập lại** starts a fresh sign-in.
6. Hover over a message and select **•••**, or right-click it. Forwarding resends text or one available attachment (up to 16 MiB) to another conversation on the same account. Confirm the recipient before sending. Recall is subject to the service's time limits and requires the original message identifiers.

If a platform rejects authentication, a history request, or a message, stop and check the official client rather than repeatedly retrying. After an uncertain send, check the conversation before sending again.

## Architecture

```mermaid
flowchart LR
    UI["Windows desktop UI"] <--> Core["Rust application core"]
    Core <--> M["Messenger worker · Go"]
    Core <--> Z["Zalo worker · Node.js"]
    M <--> MS["Messenger"]
    Z <--> ZS["Zalo"]
    Core <--> Local["Local account data"]
```

The application core coordinates separate connector workers and presents a common conversation model. The local UI uses bounded message buffers and on-demand history pagination to reduce unnecessary memory and rendering overhead. The connectors are not official provider APIs.

| Directory | Purpose |
| --- | --- |
| `src/` | Rust desktop application and core state |
| `workers/messenger/` | Messenger connector |
| `workers/zalo/` | Zalo connector |
| `tests/` | Fixture-based application and UI tests |
| `docs/` | Technical notes, design history, and testing documentation |

## Privacy and security

ChatHub handles sensitive account and message data locally, but **local storage does not automatically mean secure storage**. The repository documents important limitations of its current development implementation. The exact behavior of the packaged release may differ:

- Runtime data is stored separately from the repository, in `%LOCALAPPDATA%\ChatHub`.
- Session files are protected with Windows DPAPI for the current user. ChatHub does not store the Messenger secure-storage PIN.
- The Messenger device-key database is protected by Windows file permissions, **not encrypted at the database level**.
- Experimental Zalo phone-history processing may temporarily leave decrypted files in the local data directory. A forced shutdown can leave residual files; deletion is not guaranteed to be a secure wipe.
- ChatHub saves a protected local Messenger inbox cache. Seeing a cached conversation does not establish a live connection. Removing the local cache does not revoke the remote session.
- Use only your own authorized account and data. Do not share session files, authentication material, private message histories, or unredacted logs. Revoke sessions using the official platform controls when necessary.

No login sessions, cookies, private messages, phone backups, proprietary Zalo PC libraries, or compiled binaries belong in the public repository. Use synthetic fixtures when developing or reporting an issue. For additional filesystem protection, use Windows device or disk encryption.

## Current limitations

- This is actively developed software with experimental integrations, not a stability or compatibility guarantee.
- Encrypted Messenger history depends on the user's authorized secure-storage backup and account compatibility. Recent fixture tests do not establish full recovery with real accounts.
- The experimental Zalo phone-history importer supports only the documented legacy transfer format, not the newer sync-v2 flow. Compatibility with actual accounts and backups is not guaranteed.
- Messages that cannot be decoded or rendered may be omitted or shown as placeholders. Some media formats are not supported.
- Services can change protocols, expire sessions, restrict accounts, or disconnect a connector. For missing messages or account issues, check the official service.
- The app does not guarantee delivery after a network interruption. A send may have reached the server before an acknowledgement was lost.
- Memory limits are bounded for normal rendering, but the prototype cannot guarantee avoidance of all out-of-memory errors.

See [Zalo phone history notes](docs/zalo-phone-sync.md) and [Messenger history and media notes](docs/messenger-photos-history.md) for more implementation context.

## Testing

The [Windows test plan](docs/testing.md) includes [267 manual and simulated cases in Vietnamese](docs/test-cases.tsv). Download the [Excel test workbook](https://github.com/Quyen0305/ChatHub/releases/download/v1.2.0/ChatHub-Test-Cases-v1.2.0.xlsx) to record each run and review automated results.

The repository includes fixture-based tests for the application and connectors, along with UI tests. Use the v1.2.2 tag or matching source package for release-specific verification. The build script is the reference for development environment configuration.

```powershell
# From the repository root
cargo test --locked
node --test workers/zalo/normalize.test.mjs

# Messenger worker
Push-Location workers/messenger
go test ./...
Pop-Location

# UI tests (requires Playwright and Edge)
node --test --test-isolation=none tests/ui.test.cjs
```

If Playwright is installed in a separate location, set the optional `CHATHUB_PLAYWRIGHT` environment variable to its module path. When running Go tests, use the cache settings documented by the build script.

Default tests should use synthetic data and must not log in to or send messages from real accounts. Any explicitly opt-in integration tests require appropriate authorization and controlled test accounts.

## Contributing

ChatHub is still evolving. Contributions that improve usability, connector reliability, accessibility, performance, documentation, and safe local data handling are welcome for review.

1. Check [existing issues](https://github.com/Quyen0305/ChatHub/issues) before opening a new one.
2. Describe the problem, your Windows version, expected versus actual behavior, and steps to reproduce using synthetic data.
3. For a code change, keep the scope focused, add or update relevant fixture tests, and explain any changes to data handling or connector behavior.
4. Open a pull request with the test results and any known limitations.

Never include real conversation content, login tokens, account keys, contact information, or unredacted screenshots in issues or pull requests. If you find a security issue involving personal data or credentials, avoid sharing exploit details publicly; first check the repository's [security page](https://github.com/Quyen0305/ChatHub/security).

## Project branding

<p align="center">
  <img src="chathub-icon.png" alt="ChatHub project icon" width="144">
</p>

## License

ChatHub's prototype code is distributed under the **GNU Affero General Public License, version 3 or later**. See [LICENSE](LICENSE) and [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md) for the applicable license and third-party attribution.

The names Messenger and Zalo belong to their respective owners. This project makes no claim of affiliation or endorsement.

---

## Tiếng Việt

**ChatHub** là ứng dụng mã nguồn mở đang được phát triển cho Windows, giúp người dùng quản lý hội thoại Messenger và Zalo cá nhân trong một giao diện. Ứng dụng sử dụng Rust, các worker kết nối riêng biệt và lưu trữ dữ liệu theo thiết kế cục bộ.

### Chức năng hiện tại

- Danh sách hội thoại chung, tìm kiếm, bộ lọc, ảnh đại diện và phân nhóm theo ngày.
- Di chuột lên tin nhắn rồi chọn **•••** hoặc nhấp chuột phải để trả lời, sao chép, tải tệp gốc còn khả dụng hoặc yêu cầu thu hồi tin của bạn. Zalo cần đồng bộ đủ mã tin gốc.
- Chuyển tiếp bằng cách gửi lại nội dung hoặc từng tệp tối đa 16 MiB vào hội thoại khác trên cùng tài khoản. Kiểm tra người nhận trước khi xác nhận.
- Tải lịch sử khi cuộn và hiển thị một số hình ảnh, nhãn dán, biểu cảm nhận được.
- Giao diện Hạ Long có cảnh ngày và đêm, nhạc nền khi mở ứng dụng, tùy chỉnh độ trong và giảm chuyển động.
- Có thể kéo và thu nhỏ cửa sổ gọi khi chia sẻ màn hình. Gọi thoại và video còn thử nghiệm, chưa xác minh cuộc gọi thật giữa hai thiết bị.
- Khôi phục lịch sử Messenger mã hóa và nhập lịch sử từ điện thoại Zalo ở mức thử nghiệm, tùy khả năng tương thích.

### Dùng Messenger trên hai máy

Đăng nhập riêng trên mỗi máy và giữ dữ liệu phiên trên máy đó. Khi danh sách đã hiện nhưng chưa nhận được tin, mở **Cài đặt → Messenger** để xem kết nối tin thường và tin mã hóa. Chọn **Thử lại** để kết nối bằng phiên đã lưu. Nếu Facebook yêu cầu xác minh hoặc phiên đã hết hạn, chọn **Đăng nhập lại**. **Mở PIN** dùng để khôi phục lịch sử mã hóa khi tài khoản hỗ trợ.

### Tải xuống và cài đặt

[Tải bộ kiểm thử Excel](https://github.com/Quyen0305/ChatHub/releases/download/v1.2.0/ChatHub-Test-Cases-v1.2.0.xlsx) hoặc xem [hướng dẫn chạy 267 ca kiểm thử](docs/testing.md).

Nếu đang dùng v1.0.0, v1.1.0, v1.2.0 hoặc v1.2.1, chọn **Cài đặt → Kiểm tra cập nhật → Tải bản mới → Cài và khởi động lại**.

Nếu cài mới hoặc đang dùng bản đánh số theo ngày, [tải ChatHub v1.2.2 Portable](https://github.com/Quyen0305/ChatHub/releases/download/v1.2.2/ChatHub-Portable-Windows-x64-v1.2.2.zip), giải nén toàn bộ vào thư mục mới có quyền ghi, giữ nguyên `bin/` và `workers/`, rồi chạy `ChatHub.exe`. Ứng dụng cần Windows 10/11 x64 và WebView2 Runtime. Windows N cần Media Feature Pack để gọi. Gói Portable đã kèm Node.js, FFmpeg và bộ đọc VNG, không cần cài Zalo PC.

Để tự build v1.2.2, dùng [gói mã nguồn của bản phát hành](https://github.com/Quyen0305/ChatHub/releases/download/v1.2.2/ChatHub-Source-v1.2.2.zip) hoặc thẻ `v1.2.2`. Cần Rust MSVC, Windows SDK / C++ Build Tools, Go theo `workers/messenger/go.mod`, GCC, `windres`, Node.js 24+ và npm. Để build từ nhánh main, chạy các lệnh sau trong PowerShell.

```powershell
git clone https://github.com/Quyen0305/ChatHub.git
cd ChatHub
.\build.ps1
.\ChatHub.exe
```

### Lưu ý

Đây là bản thử nghiệm sử dụng connector không chính thức, không phải sản phẩm của Meta hoặc Zalo. Chỉ kết nối tài khoản và dữ liệu bạn có quyền truy cập. Không dùng ứng dụng để vượt kiểm soát truy cập, gửi tin tự động hoặc thu thập dữ liệu của người khác. Gọi thoại/video và chia sẻ màn hình còn thử nghiệm; không bảo đảm gửi tệp đính kèm hoặc khôi phục toàn bộ lịch sử.

Dữ liệu chạy được đặt tại `%LOCALAPPDATA%\ChatHub`, tách khỏi mã nguồn. Một số dữ liệu khóa và bản sao tạm không được mã hóa đầy đủ ở cấp tệp; không chia sẻ thư mục này, thông tin đăng nhập hoặc log chứa tin nhắn. Xem mục [Privacy and security](#privacy-and-security) để hiểu các giới hạn hiện tại.

Để đóng góp, hãy tạo [issue](https://github.com/Quyen0305/ChatHub/issues) hoặc pull request kèm mô tả, dữ liệu giả lập và kết quả kiểm thử. Xem [giấy phép](LICENSE) và [ghi nhận thư viện bên thứ ba](THIRD_PARTY_NOTICES.md).
