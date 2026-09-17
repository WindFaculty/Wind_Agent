Mình chốt thiết kế: **router chạy thành service riêng; Wind gửi một request logic và chờ kết quả cuối, đồng thời nhận trạng thái tiến độ.** Router ưu tiên key khác của cùng provider/model khi bị rate limit, chờ trong ngân sách nếu hết key, và lưu trạng thái để phục hồi sau restart.

Vì chọn service riêng, thay đổi này không chỉ là sửa retry: cần xử lý thêm kết nối Wind–Router, quyền sở hữu request và trường hợp mất kết nối nhưng provider vẫn đang xử lý.

Kế hoạch dưới đây dựa trên các module đã đọc tại commit [`c52c797`](https://github.com/WindFaculty/Wind_Agent/commit/c52c7976844f3c449229a9195fb3f95091e55bbe), giới hạn trong router, timeout, credential pool, persistence, CLI và kiểm thử.

**1. Kiến trúc đích và nguyên tắc bắt buộc**

```mermaid
flowchart TD
    W["Wind CLI / Agent workers"] --> C["Router client"]
    C --> S["Router service"]
    S --> Q["Điều phối request và quota"]
    Q --> A["Provider adapters"]
    A --> P["KiraAI / OpenRouter / Google"]
    S --> D["Database: requests, attempts, events, health"]
    S --> K["Credential resolver"]
```

| Thành phần          | Trách nhiệm                                                                       |
| ------------------- | --------------------------------------------------------------------------------- |
| Wind Agent          | Mục tiêu task, lịch sử hội thoại, tổng ngân sách, thực thi tool, xác minh kết quả |
| Router client       | Gửi request, chờ kết quả, nhận event, reconnect và gửi cancel                     |
| Router service      | Quản lý vòng đời request, chọn key, quota, retry, deadline, persistence           |
| Provider adapter    | HTTP/SSE, chuẩn hóa phản hồi và lỗi                                               |
| Credential resolver | Đọc secret ở phía router; không truyền key qua Wind                               |

Các nguyên tắc:

* **Một logical request có thể có nhiều physical attempt**, nhưng chỉ có một kết quả cuối được công nhận.
* Wind không tự retry provider. Khi mất kết nối, client truy vấn lại request cũ trước.
* Key cùng provider/model được ưu tiên trước khi xét fallback khác.
* Benchmark khóa provider/model; không tự đổi model để cứu điểm.
* Mặc định chỉ dùng model free; model paid cần quyền rõ ràng, kể cả khi fallback.
* Router không thực thi tool.
* Không ghép response hoặc tool-call fragments của hai attempt.
* Chờ quota không chiếm slot gọi provider.
* Cancel và deadline phải có hiệu lực cả khi đang xếp hàng, chờ quota hoặc streaming.

**Phân nhóm quota:** KiraAI/OpenRouter và các provider khác cấu hình mỗi key vào nhóm độc lập theo thông tin bạn cung cấp. Google phải khai báo nhóm quota thực tế theo project/phạm vi giới hạn; không mặc định mọi Google key dùng chung một quota.

---

**2. Phase 0 — Xác nhận baseline và chốt hợp đồng kiến trúc**

**Mục tiêu:** xác định đầy đủ các điểm gọi gateway trước khi tách service.

Công việc:

1. Lập bản đồ đường đi:

   * Wind runtime → gateway.
   * Gateway → candidate selection → dispatch → attempt.
   * Adapter → stream assembler → consumer.
   * Usage/error → database và CLI.
2. Đọc các caller và test chưa được kiểm tra trong lượt phân tích hiện tại.
3. Xác nhận invariant hiện có về replay, commitment, cancellation và cost policy.
4. Ghi ADR mô tả:

   * Router service sở hữu request lifecycle.
   * Wind sở hữu task lifecycle.
   * Ranh giới retry và stream commitment.
   * Phạm vi triển khai đầu tiên: **một router instance hoạt động, nhiều Wind client**.
5. Lưu baseline SHA, cấu hình và kết quả các test liên quan.

**Tác động dự kiến:** tái sử dụng `wind-model` và provider adapters; bổ sung executable service và client mỏng theo cấu trúc workspace thực tế. Không nhân đôi business logic routing.

**Nghiệm thu:** mỗi điểm gọi gateway có phương án chuyển đổi, và không tồn tại hai tầng cùng sở hữu retry.

---

**3. Phase 1 — Hợp đồng Wind–Router và bộ khung service**

**Mục tiêu:** một request đi qua service riêng và trả kết quả tương đương luồng hiện tại.

API đề xuất:

| API                                              | Mục đích                                       |
| ------------------------------------------------ | ---------------------------------------------- |
| `POST /v1/model-requests`                        | Tạo hoặc nhận lại request theo idempotency key |
| `GET /v1/model-requests/{id}`                    | Đọc trạng thái/kết quả cuối                    |
| `GET /v1/model-requests/{id}/events?after_seq=…` | Nhận SSE, nối lại từ event đã nhận             |
| `POST /v1/model-requests/{id}/cancel`            | Yêu cầu hủy idempotent                         |
| `GET /health/live` và `/health/ready`            | Kiểm tra service và khả năng nhận request      |

Wind có API tiện dụng dạng `execute_and_wait(...)`. Bên dưới, client submit rồi theo dõi request; “đồng bộ” là hành vi đối với agent, không phải một HTTP connection bắt buộc tồn tại đến cuối.

Request cần có:

* `request_id`, `session_id`, `turn_id`.
* Idempotency key và hash payload.
* Model/provider constraints.
* Messages, tool schemas và generation settings.
* Ngân sách thời gian/token/attempt.
* Routing profile và cancellation context.

Router phải tự kiểm tra quyền truy cập và giới hạn cấu hình; client không thể nâng quyền paid bằng cách gửi một trường trong payload.

**Triển khai ban đầu:** bind loopback mặc định; dùng token xác thực local. Khi chạy container, cấu hình địa chỉ truy cập và credential riêng, không mở service ra mạng mặc định.

**Test bắt buộc:**

* Submit lặp cùng key/cùng payload → cùng request.
* Cùng key/khác payload → báo conflict.
* Ngắt SSE rồi reconnect → không tạo attempt mới.
* Response và tool calls được bảo toàn qua serialization.

**Nghiệm thu:** CLI gọi model thành công qua process router riêng; không cần provider key trong process Wind.

---

**4. Phase 2 — Lưu request, attempt và phục hồi restart**

**Mục tiêu:** request không biến mất khi client hoặc router restart.

Trạng thái request đề xuất:

```mermaid
stateDiagram-v2
    [*] --> Queued
    Queued --> Running
    Running --> WaitingRetry
    WaitingRetry --> Queued
    Running --> Succeeded
    Running --> RecoveryRequired
    RecoveryRequired --> Queued
    RecoveryRequired --> Failed
    Queued --> Cancelled
    WaitingRetry --> Cancelled
    Running --> Cancelled
    Queued --> Expired
    WaitingRetry --> Expired
    Running --> Expired
    Running --> Failed
```

Database cần quản lý:

| Nhóm dữ liệu | Nội dung                                                                    |
| ------------ | --------------------------------------------------------------------------- |
| Requests     | Payload cần để phục hồi, constraints, trạng thái, deadline, policy revision |
| Attempts     | Provider/model/key reference, thời gian, kết quả, loại timeout, usage       |
| Events       | Sequence tăng dần, trạng thái và dữ liệu cần replay                         |
| Quota/health | Cooldown, disabled credential, trạng thái probe                             |
| Ownership    | Lease, owner generation và fencing token                                    |

Công việc:

* Commit kết quả và terminal event một cách nhất quán.
* Lưu `next_eligible_at` khi chờ quota.
* Dùng thời gian monotonic khi process đang chạy; lưu deadline UTC để phục hồi qua restart.
* Attempt thuộc generation cũ không được ghi đè kết quả generation mới.
* Lưu dữ liệu request có kiểm soát truy cập và retention; không lưu API key hoặc nội dung reasoning vào log.

**Phục hồi theo tình huống:**

* Đang chờ quota: tiếp tục đợi đến thời điểm hợp lệ, nếu còn deadline.
* Đã hoàn tất: trả lại kết quả đã lưu.
* Đang gọi provider khi router chết: đánh dấu kết quả chưa rõ.
* Chỉ thử lại nếu chưa vượt ranh giới commitment và policy cho phép.
* Đã phát nội dung/tool call theo commitment hiện tại: trả lỗi interrupted rõ ràng, không replay mù.

**Không hứa “provider chỉ xử lý đúng một lần”.** Sau lỗi mạng/restart có thể không biết upstream đã tính phí hay hoàn thành chưa. Hệ thống bảo đảm không công nhận nhiều kết quả cuối cho một request và ghi rõ attempt có trạng thái chưa xác định.

**Nghiệm thu:** restart ở từng trạng thái không làm mất request, tạo hai kết quả cuối hoặc phục hồi request đã bị cancel.

---

**5. Phase 3 — Credential pool và điều phối quota**

**Mục tiêu:** nhiều key được quản lý thành tài nguyên dùng chung của service.

Cấu hình mỗi credential gồm:

* Credential ID và secret reference.
* Provider, endpoint và trạng thái enabled.
* Quota group.
* Priority và giới hạn concurrency.
* Phạm vi model được phép.
* Health/cooldown hiện tại.

Thuật toán chọn:

1. Lọc quyền truy cập, provider/model constraint.
2. Loại key bị vô hiệu hóa hoặc chưa hết cooldown.
3. Kiểm tra quota group và concurrency.
4. Ưu tiên key khả dụng cùng provider/model.
5. Phân phối cân bằng giữa các key cùng ưu tiên.
6. Nếu không có key khả dụng, tính thời điểm sớm nhất có thể thử.
7. Chờ nếu ngân sách cho phép; nếu không, trả lỗi cụ thể.

**Google:** nhiều key cùng quota group phải nhận chung tín hiệu cooldown. Với key độc lập, lỗi một key không làm khóa cả provider.

Bổ sung lease cho half-open probe để router restart không để lại probe “đang chạy” vĩnh viễn.

**Test bắt buộc:**

* Key A bị 429 → key B độc lập được chọn.
* A/B chung nhóm → B không được dùng để lặp lại request trước thời điểm hợp lệ.
* Hai key cùng cooldown → request chờ và tự tiếp tục.
* Key auth lỗi → cách ly key, xét key khác được phép.
* Nhiều client không vượt concurrency đã cấu hình.

**Nghiệm thu:** route selection có thể giải thích được qua event, không xuất secret.

---

**6. Phase 4 — Thay vòng dispatch bằng điều phối có chờ**

**Mục tiêu:** thay hành vi “duyệt một lượt rồi exhausted” bằng vòng xét route dựa trên trạng thái và thời gian.

Mở rộng logic hiện có trong `dispatch.rs`, `routing/health`, `routing/backoff` và `routing/budget`.

| Sự kiện               | Hành vi                                             |
| --------------------- | --------------------------------------------------- |
| Rate limit            | Ghi cooldown, thử key độc lập khác; nếu hết thì chờ |
| Lỗi mạng/5xx tạm thời | Retry có backoff/jitter trong ngân sách             |
| Key không hợp lệ      | Cách ly credential; không retry cùng key            |
| Payload sai           | Trả lỗi request, không quay vòng key                |
| Context quá dài       | Trả lỗi để Wind xử lý context                       |
| Deadline tổng hết     | Kết thúc request, không lên lịch retry nữa          |
| Lỗi sau commitment    | Trả interrupted, không nối response từ attempt khác |

Yêu cầu bổ sung:

* Không rút ngắn `Retry-After` hợp lệ để thử sớm.
* Có giới hạn tổng attempts, attempts/key và thời gian chờ.
* Chờ cooldown không tiêu thụ attempt budget.
* Hàng đợi có giới hạn để tránh đầy bộ nhớ.
* Có cơ chế công bằng giữa session, tránh một task chiếm hết key.
* Phân biệt slot request đang chờ với slot transport thực sự đang chạy.
* Worker transport chưa dừng thật vẫn giữ slot tương ứng.

**Nghiệm thu:** các kịch bản 429 → đổi key → chờ → thành công chạy trọn vẹn, hủy được ở mọi điểm và không tạo retry storm.

---

**7. Phase 5 — Tách deadline và nhận diện tiến độ stream**

**Mục tiêu:** xử lý đúng vấn đề 120 giây mà không biến router thành nơi chờ vô hạn.

| Giới hạn                       | Phạm vi                                        |
| ------------------------------ | ---------------------------------------------- |
| Task deadline                  | Wind cung cấp, bao trùm cả công việc khác      |
| Logical request deadline       | Queue + quota wait + tất cả attempt            |
| Attempt timeout                | Một lần gọi provider                           |
| First meaningful event timeout | Chờ dữ liệu model hữu ích đầu tiên             |
| Stream idle timeout            | Không nhận thêm dữ liệu hữu ích                |
| Transport cleanup grace        | Thời gian dừng worker và giải phóng tài nguyên |

Công việc:

* Thay một trần 120 giây áp dụng chung bằng profile có giới hạn rõ.
* Request deadline bắt đầu khi service nhận request, không bắt đầu lại sau queue hoặc retry.
* Không coi event `Started` nội bộ hay heartbeat thuần túy là token model.
* Reasoning delta được tính là tiến độ dù chưa có text hiển thị.
* Ghi riêng:

  * Thời điểm nhận dữ liệu đầu tiên.
  * Reasoning/content/tool-call delta đầu tiên.
  * Thời điểm chunk hữu ích cuối.
  * Khoảng idle dài nhất.
* Timeout trả về loại cụ thể: queue, quota wait, first event, idle, attempt hoặc deadline tổng.

Profile reasoning có thể thử attempt timeout **360 giây**, nhưng đây là giá trị hiệu chỉnh bằng test, không phải bảo đảm đủ cho mọi model. Luôn bị chặn bởi ngân sách request/task còn lại.

**Test bắt buộc:**

* Reasoning liên tục hơn 120 giây vẫn hoàn tất nếu budget cho phép.
* Chỉ có heartbeat, không có tiến độ → timeout đúng.
* Stream đứng giữa chừng → idle timeout.
* Chờ quota gần hết deadline → không tạo attempt chắc chắn không còn ngân sách theo policy.
* Timeout local không bị biến thành kết luận provider outage.

**Nghiệm thu:** mọi timeout giải thích được bằng loại giới hạn và timestamp thực tế.

---

**8. Phase 6 — Tích hợp Wind client, CLI và diagnostics**

**Mục tiêu:** agent tiếp tục chờ request logic trong khi người dùng thấy rõ trạng thái.

CLI hiển thị ví dụ:

```text
Đang gọi KiraAI · qwen3.8-flash
Key primary bị giới hạn; chuyển sang key secondary
Các key đang cooldown; thử lại sau 24 giây
Đang nhận phản hồi
Hoàn tất
```

Không hiển thị secret hoặc nội dung reasoning.

Công việc:

* Chuyển composition root của Wind sang router client.
* Giữ provider adapters và secret resolver ở service.
* Reconnect dùng `request_id` và `after_seq`.
* Ctrl+C gửi cancel; cancel lặp vẫn an toàn.
* Mất kết nối không tự tạo request mới.
* Thêm lệnh quản lý service/status/health theo convention CLI của repo.
* Log liên kết task → logical request → attempt.
* Usage tách token được ghi nhận và usage chưa xác định; không ghi thiếu usage thành 0.
* Trả lỗi cuối kèm lịch sử attempt đã redacted.

Việc đóng Wind không mặc định hủy request: router tiếp tục trong deadline và lưu kết quả. Hủy chủ động là một thao tác riêng.

**Nghiệm thu:** đóng/mở lại client có thể lấy trạng thái và kết quả request cũ; CLI giải thích được lý do chờ hoặc thất bại.

---

**9. Phase 7 — Kiểm thử tích hợp và chuyển đổi**

Thực hiện theo ba lớp:

| Lớp                  | Nội dung                                                             |
| -------------------- | -------------------------------------------------------------------- |
| Deterministic tests  | Fake clock, scripted provider, routing, timeout, cancel, quyền model |
| Process integration  | Nhiều Wind client, kill/restart router, reconnect, database recovery |
| Live smoke/benchmark | Xác nhận tích hợp thực tế và đánh giá thay đổi                       |

Các tình huống phải có:

1. 429 với `Retry-After`.
2. Hai key độc lập và hai key chung quota group.
3. Tất cả key cooldown.
4. Credential auth lỗi.
5. Provider lỗi trước và sau commitment.
6. Tool-call stream bị cắt.
7. Router chết khi chờ, khi streaming và sau khi đã lưu kết quả.
8. Client mất kết nối trước khi nhận submit response.
9. Cancel đua với completion.
10. Paid route chưa được phép không nhận bất kỳ dispatch nào.
11. Database lỗi/không ghi được: service không báo đã nhận bền vững khi chưa lưu thành công.
12. Transport không chịu dừng không làm vượt concurrency.

Sau khi các gate trên đạt:

* Chạy một tập khoảng 6–10 task chẩn đoán, giữ cố định provider/model và 2 worker.
* Chọn đại diện nhóm timeout, task từng PASS và task chạy dài.
* Tạo run mới, lưu binary SHA, config hash và dataset identity.
* So sánh timeout, thời gian chờ, attempts, usage và reward.
* Nhóm completion guard vẫn có thể thất bại vì nằm ngoài phạm vi lần này.

**Không dùng việc tăng điểm benchmark làm điều kiện duy nhất để nghiệm thu router.** Router đúng phải phục hồi và báo lỗi chính xác, ngay cả khi model vẫn giải sai bài.

---

**10. Tiêu chí hoàn thành toàn bộ**

Bản sửa được coi là hoàn tất khi:

* Wind dùng router service riêng qua một request logic có thể theo dõi lại.
* Router tự đổi key độc lập, chờ cooldown và retry trong ngân sách.
* Quota Google được quản lý theo nhóm khai báo.
* Restart giữ được request đang chờ và xử lý minh bạch attempt chưa rõ kết quả.
* Không trộn stream, không tự thực thi tool, không vượt quyền paid.
* Deadline bao phủ cả queue/chờ/retry và phân loại timeout rõ ràng.
* CLI hỗ trợ trạng thái, reconnect và cancel.
* Test đa process và kiểm thử lỗi đạt.
* Có tài liệu cấu hình, migration, vận hành và rollback.

**Thứ tự triển khai là P0 → P1 → P2 → P3 → P4 → P5 → P6 → P7.** Giữ đường gọi gateway cũ trong giai đoạn chuyển đổi để đối chiếu; chỉ chuyển mặc định sang service sau khi test tích hợp đạt. Không tự fallback ngầm sang gateway cũ khi service lỗi, vì điều đó sẽ tách đôi quota state và có thể tạo request trùng.
