# SPEC-identity-crypto

D22/D25: triển khai theo ADR-005, không chờ gate chủ dự án. Normal dependency chỉ core-types và primitive đã review; không IO, path hay Drive.

- Identity: Ed25519/X25519, DeviceId SHA256 domain-separated; RNG OS fallible, private key zeroize và không Debug/Display. Ed25519 verify_strict, HPKE RFC9180 Base bound recipient/purpose/item/epoch; keywrap signed, không chỉ tin appProperties.
- Envelope CPF2: header147 byte cố định/bounded; header và body_len được ký cùng ciphertext và là AAD. Kiểm signature/trust/domain/epoch trước decrypt. Payload metadata/names đều nằm trong ciphertext, parse bất kỳ không panic; object oversized bị từ chối. Revision v2 theo D26, không nhận JSON v1.
- Blob: aead-stream StreamBE32<XChaCha20Poly1305>64KiB, per-blob HKDF salt32, domain item/blob/epoch; authenticated last chunk bắt buộc, cấm reorder/truncate/append. Streaming không giữ cả file trong RAM.
- Pairing: secret128 one-time; hai HKDF/HMAC domain invite/join riêng; signed invitation và join keys; root kiểm vouch/device hash; runtime/index giữ spent-invitation ledger bền, restart không replay. Bootstrap trust anchor chỉ nhận qua invitation MAC đã xác thực.
- Trust (sau review C4, 2026-10-15): chỉ ký list kế tiếp qua `sign_trust_list(root, &prior, members)`, chạy thử đúng các kiểm của `apply` trước khi trả byte; bản ký thô chỉ có sau feature `testing`. `restore` nhận list/head **do chính máy lưu** cùng `TrustFloor{n,hash,k}` lưu bền nguyên tử; thấp hơn floor → Replay, lệch → Domain; sau restore không authorize gì tới khi head tươi lại (head đã lưu chỉ được nhận lại khi `issued_at` còn trong 72 h). `verify_admission` lấy inviter từ `TrustState` tươi (phải active), từ chối thiết bị từng là thành viên và kind Ubuntu; máy mới gọi `confirm_admitted`. Revoked anchor term/seq/hash cần thêm vào CPT2 trước khi phát hành client (review M2).
- Trust: signed monotonic list/hash chain; revoked devices không giải mã epoch mới. Signed heartbeat gồm issued_at, n,k; head quá72h NeedsUser kể cả nhận lần đầu hoặc được nhả replay. Revoked anchor gồm term/seq/segment hash.

Task C1 primitives/identity; C2 envelope/keywrap; C3 stream; C4 pairing/trust. Mỗi task ≤5files; tamper/domain/limits, known vectors, restart/replay tests; checkpoint security-auditor trước coi hoàn tất. Không dùng real key/token hay Google API trong kiểm.
