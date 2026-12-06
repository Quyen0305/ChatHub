# Chat Hub — bản thử Windows

## Mã nguồn và build từ GitHub

Repository chứa mã nguồn ChatHub, kiểm thử và tài liệu; không chứa phiên đăng nhập, cookie, lịch sử tin nhắn, thư viện Zalo PC hoặc tệp chạy đã biên dịch.

```powershell
git clone https://github.com/Quyen0305/ChatHub.git
cd ChatHub
./build.ps1
./ChatHub.exe
```

Build trên Windows cần Rust MSVC/Windows SDK, Go theo `workers/messenger/go.mod`, GCC để build SQLite và Node.js 24+/npm. Dependency Messenger được ghim đúng commit công khai, không cần thư mục `research` của máy phát triển. Kiểm thử native Zalo và nhập lịch sử điện thoại cần bản Zalo PC tương thích được cài trên máy. Tài liệu cũ trong `docs` giữ lại diễn tiến phát triển; phạm vi hiện tại nằm trong README và `docs/zalo-phone-sync.md`.

Ứng dụng Windows Rust, dùng chung giao diện cho Messenger cá nhân và Zalo cá nhân. Bản hiện tại hiển thị HTML/CSS bằng WebView2 cục bộ, có giao diện native dự phòng. Hai connector kết nối trực tiếp; không chạy Messenger Web hoặc Zalo Web để đồng bộ. Trình duyệt Edge/Chrome riêng chỉ mở lúc đăng nhập Messenger.

## Mở ứng dụng

Mở duy nhất `D:\ChatHub\ChatHub.exe`. Bản này đã gồm giao diện mới và luồng đăng nhập Messenger bằng trình duyệt. Các tệp exe thử nghiệm cũ đã chuyển vào `backups` để tránh mở nhầm. Cần Edge hoặc Chrome để đăng nhập Messenger, Node.js 24+ trong PATH để chạy kết nối Zalo; máy đã có các thành phần này. Nhập bản sao điện thoại cần Zalo PC tương thích cài trên máy (đã thử bộ giải mã của 26.10.20). Không cần Rust/Go để chạy các tệp đã biên dịch.

- Bấm **Kết nối Zalo**, dùng điện thoại quét QR trong cửa sổ ứng dụng và xác nhận.
- Sau khi Zalo kết nối, ChatHub tự thử yêu cầu một bản sao lịch sử từ điện thoại đúng một lần theo tài khoản, có ghi nhớ qua các lần mở ứng dụng. Khi đã nhập thành công, dùng lại lịch sử lưu trên máy. Xác nhận trên điện thoại nếu có yêu cầu. Từ chối/lỗi/hết thời gian chờ không tạo vòng lặp yêu cầu; kết nối socket lại cũng không lặp. Bộ giải mã Zalo chạy ẩn ở chế độ Node trong lúc nhập, không mở giao diện hoặc phiên Zalo đang dùng.
- Bấm **Kết nối Messenger**: ChatHub mở Edge/Chrome trong cửa sổ riêng, dùng profile tạm mới ở chế độ riêng tư. Đăng nhập Facebook và hoàn tất mã xác minh ngay trên trang chính thức. Sau khi vào được Facebook, quay về ChatHub và bấm **Tôi đã đăng nhập**. ChatHub nhận phiên của đúng cửa sổ đó, đóng trình duyệt riêng rồi kết nối Messenger trực tiếp. Không mở website khác trong cửa sổ đăng nhập này. Không dùng/copy profile trình duyệt hằng ngày. Đây là chuyển phiên cục bộ qua CDP, không phải OAuth chính thức.
- Chọn hội thoại trong danh sách chung, nhập văn bản và bấm **Gửi** hoặc Alt+G. Enter xuống dòng; Tab chuyển trường.
- Phiên đã lưu được khôi phục ở lần mở sau. Nút kết nối bắt đầu luồng đăng nhập mới. Không chạy song song hai bản ChatHub.
- Khi Messenger kết nối, ChatHub tự mở phần khôi phục mã hóa nếu chưa có khóa bộ nhớ an toàn. Nhập **PIN bộ nhớ an toàn 6 chữ số** đã tạo trong Messenger vào hộp xác thực; lần sau dùng lại khóa đã lưu. Có thể đóng hộp thoại để tiếp tục nhận tin mới; muốn mở lại bước PIN sau khi đóng, kết nối lại Messenger. Không gửi PIN qua chat.
- ChatHub không lưu PIN. Khóa truy cập lịch sử được lưu cùng phiên trong tệp DPAPI của Windows, theo đúng tài khoản. Lượt thử PIN chỉ được thực hiện khi bấm nút; lỗi không tự thử lại. Nếu Messenger báo hết lượt, dùng ứng dụng chính thức để xử lý. Nếu đăng ký thiết bị chưa được máy chủ xác nhận, ChatHub giữ trạng thái chờ và dừng đăng ký lặp.
- Tên và ảnh đại diện Messenger được bổ sung khi có metadata, ảnh mới thay ảnh cũ trong danh sách, tiêu đề và người gửi. Nếu CDN lỗi, ứng dụng thử yêu cầu metadata mới một lần mỗi phiên. Đã bỏ nút tải ảnh thủ công. Giao diện giữ nguyên các phần tử ảnh/video/âm thanh đã tải khi cập nhật tin hoặc đổi thứ tự hội thoại, tránh nhấp nháy và tải lại ảnh không đổi.
- Mở hội thoại để tự lấy phần gần đây. **Cuộn lên** để tự lấy tin cũ hơn, áp dụng cho chat riêng và nhóm trên Messenger/Zalo. Không có nút tải, chọn ngày hay nút về tin mới. Tin cũ ghép liền với phần đang xem và giữ vị trí đọc; cuộn xuống để xem phần mới hơn. Messenger mã hóa cần mở bộ nhớ an toàn trước. Mỗi trang tối đa 100 tin, cửa sổ đang đọc giữ tối đa 300 tin để hạn chế RAM; tin mới vẫn nhận vào bộ đệm riêng.
- Danh sách hội thoại xếp theo thời điểm tin gửi hoặc nhận mới nhất. Tin trong hội thoại xếp từ cũ đến mới và có vạch phân ngày. Tải lịch sử cũ không đổi định danh hội thoại hoặc chuyển nhầm bản nháp.
- Bản này không tự gửi tin thử, tự trả lời hoặc đọc phiên từ profile trình duyệt có sẵn. Chỉ nhận phiên Facebook trong cửa sổ riêng của ChatHub sau khi bạn bấm **Tôi đã đăng nhập**.

Nút **Đóng** trong hộp đăng nhập hủy luồng và đóng cửa sổ trình duyệt riêng. Đóng/kết nối lại ứng dụng yêu cầu connector thoát, sau đó dùng Job Object riêng để dừng cả cây tiến trình nếu cần. Profile tạm chỉ được xóa trong thư mục do lượt đăng nhập đó tạo. Nếu Windows còn giữ khóa tệp hoặc ứng dụng bị dừng đột ngột, thư mục tạm có thể còn lại trong thư mục dữ liệu riêng; việc dọn dẹp là có giới hạn, không cam kết xóa an toàn dữ liệu trên ổ đĩa.

Nếu từng gặp `browser_start`: bản mới chờ cầu nối sẵn sàng trong tối đa 25 giây, thử lại khi endpoint/WebSocket chưa sẵn sàng và chấp nhận Edge chuyển sang tiến trình con. Mã lỗi mới phân biệt `browser_missing` (thiếu trình duyệt), `browser_profile` (thư mục riêng), `browser_spawn` (khởi chạy), `browser_endpoint` (chưa có endpoint), `browser_bridge` (chưa kết nối được cầu nối), `browser_exit` (launcher đã kết thúc nhưng chưa có endpoint), `browser_handoff` (chuyển phiên) và `browser_shutdown` (chưa xác nhận đóng trình duyệt). Khi lỗi nghiêm trọng hoặc hủy đăng nhập, worker thoát để ứng dụng dừng cả cây trình duyệt riêng. Không suy ra lỗi mật khẩu từ mã `browser_start` cũ.

## Phạm vi và giới hạn

Đây là bản kiểm chứng kỹ thuật. Các sửa đổi mới được kiểm thử bằng fixture, chưa xác nhận khôi phục PIN hoặc ảnh bằng tài khoản thật trong lượt sửa này. Giao diện hiện có tìm kiếm, bộ lọc, ảnh đại diện khi nền tảng cung cấp và hỗ trợ hiển thị một số loại ảnh/nhãn dán/biểu cảm đã nhận; chưa có gọi thoại/video hoặc gửi đính kèm. Ảnh không tải được dùng ký tự đại diện. Ảnh mã hóa nhúng có giới hạn 512 KiB; tổng khung sự kiện quá lớn chuyển sang thông báo thay thế để không ngắt kết nối.

Lịch sử Messenger mã hóa chỉ lấy được dữ liệu có trong bản sao bộ nhớ an toàn, chỉ dùng định danh mã hóa đã xác nhận. Mỗi hội thoại chỉ thử khởi tạo một lần trong mỗi phiên đăng nhập; kết nối lại không khôi phục lặp. Lượt khởi tạo lấy tối đa 3 trang × 100 tin/hội thoại, có giới hạn 5 phút mỗi đợt. Khi cuộn, ứng dụng tiếp tục theo con trỏ trước/sau của máy chủ, tối đa 100 tin mỗi trang và 2 phút mỗi yêu cầu; không dừng cố định ở trang thứ ba. Nhóm/chat thường dùng task lịch sử của kênh hội thoại với giới hạn 30 giây. Giao diện giữ tối đa 300 tin gần đây/hội thoại và một cửa sổ lịch sử 300 tin đang xem, cộng một trang chờ 100 tin. Trang tải lỗi giữ nguyên phần đang xem; cuộn tiếp để thử lại sau khoảng nghỉ khi gặp lỗi tạm thời. Các tin chưa giải mã được hoặc chưa hỗ trợ được tổng hợp trong trạng thái; không cam kết khôi phục toàn bộ lịch sử. Nội dung lịch sử Messenger không lưu ra đĩa.

Zalo chỉ cho một listener giao thức web mỗi tài khoản: mở thêm Zalo Web có thể ngắt kết nối ChatHub, dù ChatHub không chạy trình duyệt. Danh sách ban đầu gồm tối đa 1.000 bạn và các nhóm máy chủ liệt kê, tải metadata theo lô 50. Lịch sử máy chủ và mỗi nhóm mở lần đầu vẫn khởi tạo một lần, nhận tin mới liên tục. Lượt đồng bộ điện thoại riêng sử dụng luồng chuyển bản sao v1 còn có trong Zalo PC, đọc định dạng SQLite 0/1, kiểm tra cấu trúc/số lượng/tài khoản và ánh xạ ID trước khi ghép chat riêng/nhóm. Khi cuộn, ghép các tin đọc được trong bản sao với trang máy chủ, tối đa 100 tin/lượt. Chưa hỗ trợ luồng sync-v2; chưa xác nhận máy chủ/tài khoản thực tế còn chấp nhận v1 hay giải mã được bản sao thật. Một số loại tin/ảnh/tệp chưa hiển thị đầy đủ; không khẳng định phục hồi toàn bộ lịch sử. Bản sao đã kiểm tra và ánh xạ ID được lưu trong thư mục dữ liệu riêng để mở lại mà không yêu cầu điện thoại đồng bộ lại. Nếu lượt trước lỗi/dở dang, ứng dụng báo chưa hoàn tất và không tự gửi lại. Xem `docs/zalo-phone-sync.md`.

Hai connector là không chính thức; có thể hỏng khi nền tảng đổi giao thức, bị thu hồi phiên hoặc hạn chế tài khoản. Messenger hỗ trợ phụ thuộc thư viện upstream và luồng xác minh của từng tài khoản. Nếu lỗi gửi hoặc mất mạng, bản nháp được giữ; ChatHub không tạo một lần gửi mới tự động. Thư viện Messenger có thể truyền lại cùng khung và cùng ID tin một lần khi ngắt mạng; chưa kiểm chứng cơ chế chống trùng của máy chủ bằng tài khoản thật. Tin có thể đã tới máy chủ trước khi mất xác nhận; kiểm tra hội thoại trước khi gửi lại. Mỗi nền tảng chỉ có một tin đang chờ xác nhận; Messenger và Zalo vẫn có thể xử lý đồng thời.

## Dữ liệu riêng

Dữ liệu runtime ở `%LOCALAPPDATA%\ChatHub`, tách khỏi mã nguồn trên D:. Thư mục chỉ cấp quyền cho tài khoản Windows hiện tại và SYSTEM. Các tệp `.session` được Windows DPAPI mã hóa theo người dùng. Mã QR tạm xóa khi kết nối thành công hoặc thoát.

Bản sao lịch sử điện thoại Zalo đã giải mã nằm tạm trong thư mục riêng `zalo-phone-*` bên trong thư mục dữ liệu này để đọc tiếp khi cuộn; không được mã hóa lại bằng DPAPI. Đóng bình thường sẽ xóa bản sao tạm, nhưng tắt cưỡng bức có thể để lại dữ liệu. Không chia sẻ thư mục dữ liệu. Mở lại ứng dụng tạo phiên worker mới và một lượt khởi tạo mới; đây không phải nhập vĩnh viễn một lần cho mọi lần mở ứng dụng.

**`messenger-keys.db` chứa khóa thiết bị mã hóa Messenger và được bảo vệ bằng quyền truy cập Windows, không được mã hóa ở cấp cơ sở dữ liệu.** Không chia sẻ hoặc đưa thư mục dữ liệu vào Git/bản sao công khai. Bảo vệ ổ đĩa bằng cơ chế mã hóa của Windows nếu cần bảo vệ trước truy cập ngoại tuyến.

Đóng ứng dụng dừng các connector, không có tiến trình tự khởi động hoặc dịch vụ nền. Cửa sổ trình duyệt đăng nhập chỉ dùng lúc đăng nhập Messenger; WebView2 chỉ hiển thị giao diện ChatHub cục bộ. Phiên đã lưu có thể vẫn còn hiệu lực ở nền tảng; xóa dữ liệu cục bộ không đồng nghĩa thu hồi phiên từ phía Meta/Zalo. Có thể xem và thu hồi thiết bị trong ứng dụng chính thức.

## Biên dịch và kiểm thử

Yêu cầu Rust MSVC + Windows build tools, Go (toolchain theo go.mod), GCC và Node.js/npm. Trong PowerShell chạy `./build.ps1`. Cache Go đặt trong `.cache` trên ổ D. Không bỏ qua lỗi kiểm thử. Các dependency được khóa phiên bản trong Cargo.lock, package-lock.json và go.sum; mã upstream tham khảo ở `research`.

Lệnh riêng: `cargo test --locked`; `node --test workers/zalo/normalize.test.mjs`; trong `workers/messenger`: `go test ./...` với môi trường cache như build.ps1.

Kiểm thử giao diện: `node --test --test-isolation=none tests/ui.test.cjs` (cần Playwright và Edge; có thể đặt `CHATHUB_PLAYWRIGHT` trỏ tới module Playwright). Chỉ dùng dữ liệu giả, không đăng nhập hoặc gửi tin thật. Một bài trình duyệt thật Messenger là opt-in; fixture lifecycle Rust có một entry không chạy trực tiếp vì được hai bài vòng đời gọi riêng. Kết quả lượt sửa mới ghi trong `docs/messenger-photos-history.md`.

## Giấy phép

Mã prototype: AGPL-3.0-or-later, vì liên kết với mã Messenger AGPL. Xem LICENSE và THIRD_PARTY_NOTICES.md. Dữ liệu tài khoản và các bản sao tin nhắn không nằm trong repository.


Giao diện chỉ nhận toàn bộ bộ đệm tin của hội thoại đang chọn; hội thoại khác gửi một tin xem trước. Tối đa một lượt đọc trạng thái giao diện chạy cùng lúc, có giới hạn chờ 10 giây. Điều này giảm dữ liệu cấp phát trong WebView2; không cam kết loại bỏ mọi lỗi thiếu bộ nhớ khi Windows đã gần giới hạn bộ nhớ cam kết.
