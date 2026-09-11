# Recording Feasibility Report — G00-07

Trạng thái: **LIMITED** — ma trận khả thi đã lập; capture WGC/WASAPI/REC chưa chạy (deferred G11/G12). Không chặn coding MVP. Nguồn: [SP-07](../../architecture/spikes/SP-07-recording.md), `spikes/SP-07-recording/evidence/run.json`, [ADR-014](../../adr/ADR-014-technology-and-capability-baseline.md).

## 1. Ma trận đầu ra g00.md §10

| Hạng mục | Kết quả |
|---|---|
| Hardware | ASUS ROG Strix G16: RTX 5060 Laptop 8 GB, Intel UHD; Realtek HD Audio; webcam ASUS FHD; NVMe 954 GB |
| Driver | NVIDIA 610.74; Intel 32.0.101.7076 |
| OS | Windows 11 25H2 build 10.0.26200 (non-admin) |
| Capture backend | WGC: OS hỗ trợ (build > 10.0.17763); D3D11 khả dụng ở mức OS/feature; **frame path chưa test** |
| Audio backend | WASAPI: thiết bị enumerate được (Realtek/NVIDIA; mic array, webcam); **loopback capture chưa chạy** |
| Encoder availability | NVENC có mặt: `h264_nvenc`, `hevc_nvenc`, `av1_nvenc`; benchmark 1080p30 2s = 656 ms (nhanh hơn realtime); software fallback `libx264` = 683 ms |
| Known limitations | Capture chưa code; A/V sync, GPU memory khi agent chạy nặng, driver update chưa đo |
| Failure modes | Chưa quan sát trực tiếp (chưa capture); dự kiến: driver/GPU init fail, resolution/FPS vượt capability, disk full, encoder crash, locked screen |
| G12 estimation impact | Ước lượng G12 giữ **6–12 người-tuần**; rủi ro giảm vì phần cứng/encoder/audio hiện diện |

## 2. Map case g00.md

| Test | Trạng thái | Ghi chú |
|---|---|---|
| CAP-01 WGC enumerate/capture/stop | BLOCKED (deferred) | OS support xác định; capture code chưa viết |
| CAP-02 D3D11 frame path | BLOCKED (deferred) | D3D11 khả dụng OS-level; frame path chưa test |
| AUD-01 WASAPI system audio | BLOCKED (deferred) | Thiết bị enumerate được |
| AUD-02 Microphone | BLOCKED (deferred) | Thiết bị enumerate được |
| ENC-01 NVENC capability detection | PASS | Phân biệt AVAILABLE/UNAVAILABLE/INIT_FAILED qua encoder list; NVENC AVAILABLE |
| ENC-02 Software fallback feasibility | PASS | `libx264` encode thật, nhanh hơn realtime |
| REC-01 Minimal recording + decode | BLOCKED (deferred) | Chưa capture nên chưa decode |

## 3. Kết luận

- Không tuyên bố capability capture/recording nào ở G00; G12 phải test WGC/WASAPI thật trước khi công bố.
- Không có hạng mục nào gây BLOCK cho G01–G04.
