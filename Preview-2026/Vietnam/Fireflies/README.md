# ChatHub · Đom đóm trên Vịnh Hạ Long

Mở **ChatHub-Ha-Long.exe** trên Windows x64 có Microsoft Edge WebView2 Runtime. Bản xem thử chạy độc lập và lưu tùy chọn trong hồ sơ riêng tại `%LOCALAPPDATA%\ChatHub-HaLong-Preview\WebView2`. Bản HTML có cùng giao diện nhưng trình duyệt có thể chặn âm thanh tự động.

## Màn chào

Nhạc mặc định là **Nắng trên vịnh**. Nút cạnh tên bài chuyển sang **Cà phê bên biển**, **Vũ điệu đom đóm** hoặc **Chỉ tiếng sóng và chim**. Bấm tên bài để tắt hoặc bật lại âm nền. Trong **Cài đặt**, chọn trực tiếp bài nhạc, chỉnh âm lượng hoặc bật **Giảm chuyển động**. Nhạc và tiếng vịnh nhỏ dần khi vào chat.

## Cuộc gọi mẫu

1. Chọn **Dùng thử ngay** rồi bấm nút gọi thoại hoặc video trong hội thoại. Để thử cuộc gọi đến, mở **Cài đặt** trong chat và chọn **Thử cuộc gọi đến**.
2. Sau khi kết nối, chọn **Chia sẻ**. Dùng **Bài trình chiếu mẫu** để xem ngay. Bấm vào trang chiếu hoặc dùng phím mũi tên trái và phải để lật trang.
3. Muốn xem hình ảnh trực tiếp, chọn **Màn hình hoặc cửa sổ** rồi chọn nguồn trong hộp thoại hệ thống. Bản mẫu chỉ hiển thị hình ảnh tại máy, không thu âm hệ thống hay truyền hình ảnh cho người khác. Camera và micrô đều mô phỏng.
4. Nút dấu trừ hoặc phím Escape thu cuộc gọi về khung nổi. Nút hình vuông phóng to hoặc khôi phục kích thước. Có thể kéo khung nổi, dừng chia sẻ từ đó và tiếp tục cuộc gọi.

## Dựng từ mã nguồn

Từ thư mục gốc ChatHub, dùng Python 3.10 trở lên. Để dựng EXE cần Visual Studio với công cụ C++ x64 và Windows SDK.

```powershell
python Preview-2026/Vietnam/Fireflies/src/build-windows.py
```

Lệnh này dựng lại cả HTML và EXE. Lần đầu cần kết nối NuGet để tải SDK WebView2 1.0.4402.50. Script kiểm tra SHA-256 của gói. Nếu chỉ cần HTML, chạy `python Preview-2026/Vietnam/Fireflies/src/build.py`. Giữ lại mẫu nền `Preview-2026/Vietnam/ChatHub-Ha-Long.html` và biểu tượng `assets/chathub.ico` khi dựng.
