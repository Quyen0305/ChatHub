# Kiểm thử ChatHub trên Windows

[Bộ 267 ca kiểm thử](test-cases.tsv) bao gồm 20 nhóm. Bản Excel có bộ lọc, cột ghi kết quả và tổng hợp tiến độ nằm trong [bản phát hành v1.2.0](https://github.com/Quyen0305/ChatHub/releases/tag/v1.2.0). Mỗi đợt kiểm thử dùng một bản sao riêng của bảng. Kết quả của các bài tự động chỉ áp dụng cho phạm vi mà bài đó kiểm tra.

## Cách chạy

- **Ưu tiên**. P0 kiểm tra luồng chính, dữ liệu hoặc quyền riêng tư. P1 kiểm tra lỗi gián đoạn, tải và phục hồi. P2 kiểm tra chi tiết hiển thị. Đây là mức ưu tiên đề xuất.
- **Kết quả**. Chọn Đạt khi thỏa mọi điều kiện. Chọn Lỗi khi tái hiện sai lệch, Bị chặn khi thiếu điều kiện, Chưa chạy khi chưa thử. Nếu xóa trạng thái, Tổng quan sẽ đếm vào Thiếu.
- **Đã kiểm**. Tỷ lệ đã kiểm tính cả Đạt và Lỗi trên toàn bộ ca. Ca bị chặn chưa có kết luận. Tự động là kết quả riêng của mã thử, không tự xác nhận các ca thủ công.
- **Bằng chứng**. Khi gặp lỗi, ghi bước đầu tiên sai, quan sát, số lần gặp trên số lượt thử và mã lỗi hoặc liên kết tới bằng chứng đã che dữ liệu. Thử lại trên bản sửa với cùng dữ liệu.
- **Windows**. Thử trên Windows 10 và 11 x64 có WebView2. Dùng máy ảo và bản sao riêng cho thử lỗi cài đặt, khóa tệp và thiếu dung lượng. Phục hồi ảnh máy ảo sau từng lượt.
- **Hai máy**. A là PC chạy ChatHub. B là điện thoại hoặc máy thứ hai. Dùng tài khoản kiểm thử được phép, thêm C cho nhóm. Thử đúng kênh ghi ở từng dòng và đảo chiều với cuộc gọi.
- **Dùng thử**. Chọn “Dùng thử ngay” nếu có sẵn tình huống. Với dữ liệu lớn, nạp mẫu trong bộ thử giao diện. Không gửi tin từ tài khoản cá nhân.
- **Mô phỏng**. Dùng sự kiện giả lập của bộ thử Rust, Node hoặc Go. Tách hồ sơ, mạng thử và kho tạm. Đặt lại dữ liệu sau từng ca. Không chỉnh phiên đang sử dụng.
- **Dữ liệu**. Tạo hai chat cá nhân trùng tên, một nhóm ba người, 300 tin có ID riêng, mốc qua ngày, một album, WebM, PDF và link. Đánh số tin để kiểm tra thiếu, trùng và thứ tự.
- **Giới hạn**. Nội dung thu hồi cần có bản gốc từng nhận hoặc được nguồn trả lại. Chỉ mục không bảo đảm tệp còn tải được. Mức GPU 1–2% là mục tiêu khi máy rảnh, cần đo trên từng máy.
- **Lưu riêng**. Giữ bản ghi chạy thử trong vùng riêng. Không đính kèm QR, PIN, cookie, tin riêng hoặc tên tài khoản thật vào báo cáo công khai.

## Kiểm tra nhanh sau mỗi lần thay đổi

1. Mở ứng dụng và kiểm tra SYS-03, HOME-03, HOME-04, FX-01 và HIS-11.
2. Xác nhận kết nối AUTH-01, AUTH-04 và khôi phục PIN-01, PIN-02.
3. Thử MSG-01, MSG-02, REP-01, ALR-01, ACT-01, BG-02 và GAL-01. Với mã có hậu tố, chạy riêng từng kênh.
4. Thử CALL-01, SHARE-01 và SHARE-04 với hai máy. Ghi cả hai phía.
5. Đo PERF-02 và PERF-08. Kiểm tra UPD-01 đến UPD-05, UPD-16 và UPD-18 trên bản cài thử.

## Lệnh kiểm tra tự động

Chạy từ thư mục gốc với môi trường theo `build.ps1`. Riêng lệnh Go chạy trong `workers/messenger`. Ba lệnh cuối lần lượt cần WebView2 trên desktop, con trỏ Windows hiển thị và kết nối GitHub.

```powershell
cargo test --locked
cargo test --locked --manifest-path workers/zalo-call/Cargo.toml
node --test tests/ui.test.cjs tests/ui-logout.test.cjs
node --test workers/zalo/normalize.test.mjs workers/zalo/history.test.mjs workers/zalo/phone-sync.test.mjs workers/zalo/photos.test.mjs workers/zalo/call-signaling.test.mjs
go test -count=1 -json ./...
cargo test --locked standalone_call_webview_renders_and_handles_window_commands -- --ignored
cargo test --locked --manifest-path workers/zalo-call/Cargo.toml windows_pointer_draws_into_capture_surface -- --ignored
cargo test --locked check_public_release -- --ignored
```

## Phạm vi và bằng chứng

| Mã | Nhóm | Mốc tham chiếu | Cần ghi nhận |
|---|---|---|---|
| SYS | Cài đặt và mở ứng dụng | [3de5d90](https://github.com/Quyen0305/ChatHub/commit/3de5d90) | Video từ khi chạy EXE đến khi cửa sổ ổn định, số cửa sổ và tiến trình. |
| HOME | Trang chào và tên | [7d8d21f](https://github.com/Quyen0305/ChatHub/commit/7d8d21f) | Video lúc dữ liệu hai kênh về khác thứ tự, số chưa đọc và bản nháp trước và sau. |
| FX | Âm thanh và hiệu ứng | [08b85ae](https://github.com/Quyen0305/ChatHub/commit/08b85ae) | Bản ghi âm ứng dụng, trạng thái hai luồng phát và tùy chọn sau khi mở lại. |
| AUTH | Kết nối và phiên | [989f5b8](https://github.com/Quyen0305/ChatHub/commit/989f5b8) | Ảnh trạng thái đã che thông tin, thời điểm kết nối và số cửa sổ đăng nhập. |
| PIN | Khôi phục Messenger | [fd87831](https://github.com/Quyen0305/ChatHub/commit/fd87831) | Ghi thứ tự sự kiện hiển thị, lỗi và đóng hộp thoại. Che toàn bộ mã PIN. |
| LIST | Danh sách và tìm kiếm | [fd18aff](https://github.com/Quyen0305/ChatHub/commit/fd18aff) | Ảnh đầu và cuối danh sách, tổng theo từng bộ lọc và ID chat đang chọn. |
| MSG | Gửi và nhận tin | [a4964e6](https://github.com/Quyen0305/ChatHub/commit/a4964e6) | Ghi mã tin ở máy A và B, thời gian gửi, nhận, số bản sao và đích nhận. |
| REP | Trả lời có trích dẫn | [0c66da4](https://github.com/Quyen0305/ChatHub/commit/0c66da4) | Ảnh cùng mã tin gốc và trả lời ở cả máy gửi lẫn máy nhận. |
| HIS | Lịch sử và cuộn | [120b8ae](https://github.com/Quyen0305/ChatHub/commit/120b8ae) | ID đầu và cuối mỗi trang, vị trí dòng neo và số lần gọi lấy dữ liệu. |
| SYNC | Lịch sử điện thoại Zalo | [120b8ae](https://github.com/Quyen0305/ChatHub/commit/120b8ae) | Số bản ghi hợp lệ, ID mốc và nguyên nhân lỗi đã lược thông tin tài khoản. |
| ALR | Thông báo và đã đọc | [a4964e6](https://github.com/Quyen0305/ChatHub/commit/a4964e6) | Ghi số tiếng, số thông báo nổi, số chưa đọc và xác nhận đọc tại máy B. |
| ACT | Trạng thái hoạt động | [a4964e6](https://github.com/Quyen0305/ChatHub/commit/a4964e6) | Mốc sự kiện, thời hạn, trạng thái tại tiêu đề và dòng danh sách cùng thời điểm. |
| BG | Chạy nền và thu hồi | [a4964e6](https://github.com/Quyen0305/ChatHub/commit/a4964e6) | Ghi thời điểm nhận gốc, nhận thu hồi, trạng thái tiến trình và nội dung trước và sau khi mở lại. |
| GAL | Kho ảnh, video, link và tệp | [a4964e6](https://github.com/Quyen0305/ChatHub/commit/a4964e6) | Ghi số mục theo loại, mục cũ nhất, thời gian đến lần hiển thị đầu tiên và khi quét xong. |
| FILE | Đính kèm và xem nội dung | [120b8ae](https://github.com/Quyen0305/ChatHub/commit/120b8ae) | Ghi kích thước theo byte, số tệp chọn và nhận, tên ở hai đầu và trạng thái gửi. |
| CALL | Cuộc gọi | [989f5b8](https://github.com/Quyen0305/ChatHub/commit/989f5b8) | Ghi trạng thái hai đầu, thời điểm chuông, âm nghe được và thời điểm nhả thiết bị. |
| SHARE | Chia sẻ màn hình | [a4964e6](https://github.com/Quyen0305/ChatHub/commit/a4964e6) | Quay đồng thời cửa sổ gửi và màn hình nhận, dùng bảng màu làm hình thử camera. |
| SAFE | Đăng xuất và dữ liệu | [120b8ae](https://github.com/Quyen0305/ChatHub/commit/120b8ae) | Tên kênh và loại bản ghi còn lại. Chỉ ghi nhận có hoặc không, không sao chép bí mật. |
| PERF | GPU, bộ nhớ và dung lượng | [56933f9](https://github.com/Quyen0305/ChatHub/commit/56933f9) | Ghi máy, GPU, độ phân giải, tần số quét, phiên bản và ba lượt đo cùng điều kiện. |
| UPD | GitHub và cập nhật | [eb18333](https://github.com/Quyen0305/ChatHub/commit/eb18333) | Ghi SHA commit, thẻ phiên bản, mã SHA-256 từng gói và bước cuối cùng thành công. |
