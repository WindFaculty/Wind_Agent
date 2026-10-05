# `evaluation/baselines/` — số đo đã ghim

Thư mục này là **identity của một lần đo**, không phải kết quả của nó.
Một file ở đây trả lời duy nhất câu hỏi: *số này được đo bởi cái gì, trên cái
gì, lúc nào?* Kết quả (solved/N, Wilson 95%, variance, task đỏ) nằm ở
[`../reports/`](../reports/).

Roadmap V2 đặt convention này ở `docs/roadmap/WIND_AGENT_V2.md:236-237`.

## Bố cục

```text
baselines/p15/
├─ <instrument>-<model>-identity.json    # ghim: harness, subset, binary, git, model
├─ <instrument>-<model>-r<N>.json       # artifact gốc của từng run, do run_bench.py ghi
└─ <instrument>-<model>-summary.json    # tổng hợp: raw numerator/denominator, Wilson, spread
```

Sinh bằng `python evaluation/bench/run_p15_baseline.py`. **Không sửa tay** file
nào ở đây: mỗi byte đều là bằng chứng, và bằng chứng bị sửa là bằng chứng không
còn đúng.

## Một số không bao giờ được gộp

`runtime` và `agent` là **hai máy đo khác nhau**, trả lời hai câu hỏi khác nhau:

| instrument | câu hỏi | `score_kind` |
|---|---|---|
| `runtime` | `wind.exe` dẫn model thì có đọc được source không | `runtime_path_pass_rate` |
| `agent` | vòng lặp tool Python (grep/read_file) có đọc được source không | `agent_tool_loop_pass_rate` |

Số của chúng **không so với nhau và không trung bình chung**. Một số trung bình
của hai số ấy mô tả không phải hệ thống nào cả. Chúng nằm ở hai file summary
riêng, khác tên, khác nhãn — đó là cố ý.

## Điều một file `identity.json` phải ghim

| trường | vì sao |
|---|---|
| `harness_sha256` | harness tự băm chính nó; hai run khác harness là hai thí nghiệm khác nhau |
| `subset_manifest_sha256` | population phải là 30 fixture *đúng*, không phải 30 fixture bất kỳ |
| `wind_exe.sha256` | harness không băm binary nó đo; hai build khác nhau không được trộn |
| `git_commit` + `git_dirty` | commit không nói câu được gì đã làm bẩn |
| `provider_config_sha256` | access policy và deadline nằm trong config, không nằm trong code |
| `verdict_label: PRELIMINARY` | xem bên dưới |

## Vì sao `PRELIMINARY` là mặc định

Roadmap nói rõ (`:428-435`): *N ≥ 30 là coverage floor có thể cấu hình, không bảo
đảm statistical power*, và *không kết luận mạnh từ 1/10 vs 2/10*.

30 task nhị phân cho khoảng tin ±15 điểm phần trăm. Một số và một số khác chỉ
khác nhau ở vài task thì **khoảng tin của chúng chồng nhau** — và nếu các lần
chạy cho ra cùng điểm nhưng *khác task*, thì chúng còn chưa được "ổn định" cho
dù điểm bằng nhau. `summary.json` ghi cả hai: `run_rate_spread` **và**
`all_runs_agree_on_task_set`. Chỉ điểm giống nhau là bằng chứng yếu hơn người
ta tưởng.

## Credential

Không có file nào ở đây chứa credential. `config/providers.kira-mimo.toml` chỉ
mang `credential_ref = "env://KIRAAI_API_KEY"` — một **tham chiếu**. Giá trị nằm
trong biến môi trường của shell và không bao giờ được script này đọc vào output.