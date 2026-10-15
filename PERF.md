# Hiệu năng — cross-platform-file-sharing

Ưu tiên theo D22: ứng dụng hoạt động đúng và nhanh trên ba thiết bị của chủ dự án. Đo trước khi tối ưu; mọi cải thiện phải giữ nguyên hành vi sync, khôi phục và bảo vệ dữ liệu.

## Luồng cần đo

| Luồng | Số đo chính | Dữ liệu thử |
|---|---|---|
| Quét ban đầu | file/giây, CPU, RAM đỉnh | 10.000 file nhỏ trong thư mục tạm |
| Quét lại khi không thay đổi | thời gian, số lần đọc nội dung, CPU idle | cùng bộ file, cache ấm |
| Sửa một file | độ trễ tới bản nhận, byte truyền lại | file nhỏ giữa các agent dùng Drive giả |
| Truyền file lớn | MiB/giây, CPU, RAM đỉnh | file giả 100 MiB và 1 GiB, release build |
| Resume sau gián đoạn | byte phải gửi lại, thời gian phục hồi | ngắt ở các ranh giới chunk |
| Xung đột / xóa | thời gian xử lý, giữ đủ bản có thể khôi phục | kịch bản của sim-harness |
| Android chạy nền | pin, thời gian job, độ trễ | chỉ đo trên thiết bị khi được phép |

Mục tiêu độ trễ đã chốt: desktop ≤ 1 phút; Android chạy nền khoảng 15 phút hoặc lâu hơn do hệ điều hành (A3, D16). Throughput cần đo với cùng loại file và môi trường; chưa có baseline của code sản phẩm.

## Cách đo và giữ tối ưu

- Chỉ dùng dữ liệu giả và thư mục tạm trước Phase 5. Benchmark mặc định dùng Drive giả, không gọi Google API thật.
- Dùng release build, cùng dataset và cấu hình; tách kết quả cache lạnh / cache ấm. Lặp đủ để báo median, p95 và biến thiên, không dựa vào một lần chạy.
- Đo một thay đổi mỗi lần. Chỉ giữ thay đổi cải thiện vượt biến thiên và qua kiểm tra đúng hành vi.
- Ưu tiên giảm đọc/hash/upload lặp, tái sử dụng kết nối và giới hạn số tác vụ/queue. Bộ nhớ khi truyền file phải phụ thuộc vào số chunk đang xử lý, không tỷ lệ với kích thước toàn file.
- Ghi lệnh đo, máy/môi trường, baseline → kết quả và kết luận cho mỗi thử nghiệm. Những ý tưởng không cải thiện cũng được ghi để tránh thử lại.

## Kết quả

Chưa có code sản phẩm hay số đo. Baseline đầu tiên được tạo cùng lát đồng bộ cục bộ đầu tiên; không tuyên bố tối ưu dựa trên thiết kế hoặc số đo của spike cũ.
