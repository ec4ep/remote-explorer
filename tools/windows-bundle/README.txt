GÓI THỬ WINDOWS CỦA CPFS (D30)
==============================

Gói này đo cách Windows 11 xử lý tên file, thùng rác và path dài, để agent viết
phần đồng bộ cho Windows cho đúng. Gói chỉ dùng dữ liệu giả.

Gói làm gì
- windows-probe.exe: thử thùng rác (đưa vào rồi khôi phục), path dài, file đang
  mở, đổi tên chỉ khác hoa/thường, tên đặc biệt, OneDrive (chỉ đếm, không ghi tên
  file), Controlled Folder Access. Chỉ ghi trong %TEMP%\cpfs-spike.
- fs-oracle.exe: tạo file tên giả trong %TEMP%\cpfs-oracle-*, xem NTFS coi những
  tên nào là một, rồi xóa thư mục đó. Chạy 4 lượt; hai lượt "sweep" mỗi lượt tạo
  khoảng 64 000 file.
- Gói không cần quyền admin, không kết nối mạng, không đổi cấu hình máy.
- Gói không đụng file của bạn. Ở thùng rác, gói chỉ xóa vĩnh viễn những mục do
  chính nó tạo (tên bắt đầu bằng "cpfs").

Cách chạy
1. Nên đăng nhập bằng một tài khoản Windows riêng, không phải tài khoản dùng hằng
   ngày (D30), vì phép thử có dùng thùng rác.
2. Giải nén cpfs-windows-test.zip vào một thư mục bất kỳ, ví dụ Desktop.
3. Nhấp đúp run.cmd.
   - Nếu SmartScreen báo "Windows protected your PC": chọn "More info", rồi
     "Run anyway". Các file trong gói chưa được ký số.
   - Nếu Windows hỏi có XÓA VĨNH VIỄN file nào không: chọn NO.
4. Chờ khoảng 10 đến 30 phút. Lượt "sweep" là lượt lâu nhất.
5. Khi cửa sổ báo "Xong", gửi lại cho agent file ket-qua-<ngày-giờ>.zip nằm cạnh
   run.cmd.

Kết quả chỉ chứa tên file giả, phiên bản Windows, loại ổ đĩa của %TEMP%, và số
liệu đếm. Không có tên file thật, không có nội dung file của bạn.

Kiểm tra gói không bị sửa: trước khi giải nén, so mã SHA-256 của file zip với mã
agent gửi riêng trong chat (PowerShell: Get-FileHash .\cpfs-windows-test.zip).
SHA256SUMS.txt trong gói liệt kê mã của từng file bên trong.
