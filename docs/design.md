# Thiết kế ứng dụng chat Windows — giao diện chung, không chạy trình duyệt nền

Trạng thái: hướng thiết kế cập nhật theo yêu cầu; chưa viết ứng dụng hoặc kiểm chứng bằng tài khoản thật. Thay thế thiết kế C# + WebView2 trước đây.

## Nhu cầu

Ứng dụng Windows riêng, ưu tiên nhẹ. Messenger cá nhân và Zalo cá nhân dùng chung danh sách hội thoại, khung đọc tin và ô soạn tin. Mỗi hội thoại có nhãn nền tảng; tin gửi trả về đúng dịch vụ gốc. Không chạy trang Messenger/Zalo ngầm hoặc thu thập nội dung từ trình duyệt.

## Các hướng đã cân nhắc

- Ferdium hoặc hai trang WebView2 không đáp ứng giao diện chung và yêu cầu không chạy phiên web: bỏ.
- API chính thức cho Fanpage + Zalo OA không đáp ứng loại tài khoản cá nhân đã chọn.
- Giao diện native + kết nối trực tiếp qua giao thức nhắn tin: hướng đề xuất, cần kiểm chứng bằng kết nối không chính thức.

## Kiến trúc đề xuất

Giao diện Rust native và hai mô-đun kết nối Messenger/Zalo. Không dùng Electron hoặc Tauri/WebView2. Không thêm Matrix server, Docker hay máy chủ trung gian vào kiến trúc mục tiêu. Chọn toolkit sau khi kiểm tra khả năng biên dịch Windows, nhập tiếng Việt, bàn phím và khả năng tiếp cận.

Chuẩn hóa hội thoại và tin nhắn để dùng chung giao diện. Định danh hội thoại bằng nền tảng + tài khoản + ID hội thoại; không tự gộp hai người từ hai dịch vụ. Tin gửi phải phân biệt đang gửi, thành công và thất bại; không tự gửi lại nếu chưa xác định tin trước đã được nhận hay chưa.

## Khảo sát ban đầu ngày 08/11/2026

Zalo: https://github.com/RFS-ADRENO/zca-js — thư viện TypeScript không chính thức, tài liệu có đăng nhập QR, nghe và gửi tin.

Messenger: https://github.com/mautrix/meta — bridge Go, có hỗ trợ tin mã hóa và luồng đăng nhập di động. Ghi chú phát hành có luồng iOS thử nghiệm không yêu cầu trình duyệt. Bridge đầy đủ phục vụ Matrix; không mặc định có thể nhúng nguyên khối vào ứng dụng Windows.

Đây là hướng nghiên cứu, chưa phải bằng chứng ứng dụng này hoạt động. Cần kiểm tra mã nguồn, giấy phép, khả năng tách phần kết nối và mức tiêu thụ tài nguyên trước khi chọn tái sử dụng.

Máy có cargo, rustc và Go trong PATH; chưa xác minh toolchain có thể biên dịch ứng dụng Windows.

## Đánh đổi và bảo mật

Thành phần kết nối sẵn có bằng Go/TypeScript giúp kiểm chứng nhanh nhưng có thể cần tiến trình chạy kèm. Viết lại toàn bộ bằng Rust tăng công và rủi ro, nhất là mã hóa Messenger. Người dùng chưa yêu cầu mọi thành phần đều viết bằng Rust. Chưa cam kết mức RAM; phải đo toàn bộ cây tiến trình.

Không chạy trình duyệt vẫn cần phiên xác thực và khóa thích hợp. Ưu tiên QR hoặc đăng nhập trực tiếp. Việc mở trình duyệt một lần để xác minh chưa được chốt; không giả định mọi bước xác minh đều tránh được trình duyệt.

Người dùng tự đăng nhập/2FA. Giữ bí mật cục bộ, bảo vệ bằng cơ chế Windows; không ghi cookie, token, khóa hay nội dung chat vào log. Không tắt TLS hoặc mã hóa của nền tảng. Kết nối không chính thức có thể bị thay đổi, thu hồi phiên hoặc hạn chế tài khoản.

## Kiểm chứng trước khi hoàn thiện

1. Kiểm tra Zalo QR và nhận tin mà không khởi động trình duyệt nền.
2. Kiểm tra đăng nhập Messenger, tin mã hóa và giữ khóa qua lần khởi động lại.
3. Chỉ gửi thử tới hội thoại do người dùng chọn và cho phép; kiểm tra gửi, nhận, chống hiển thị trùng và kết nối lại.
4. Khi hai kết nối đạt, làm giao diện chung, đo RAM/CPU/dung lượng và đóng gói.

Bản thử ưu tiên văn bản. Chưa bao gồm gọi thoại/video, ảnh/tệp, toàn bộ lịch sử hoặc tự trả lời. Giao diện dữ liệu giả không được coi là hệ thống chat đã hoạt động. Nếu kết nối chưa đạt, báo rõ giới hạn trước khi bàn giao.
