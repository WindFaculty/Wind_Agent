# SP-07 — Recording hardware/dependency spike (P1, capture deferred)

Trạng thái: **hoàn thành phần ma trận khả thi; capture test deferred có ghi nhận**. Owner: kỹ sư Windows graphics. Ngày chạy: 2026-09-11.

- Evidence: `spikes/SP-07-recording/evidence/run.json`.
- Máy: ASUS ROG Strix G16, Windows 11 25H2 (10.0.26200), RTX 5060 Laptop (driver 610.74) + Intel UHD, Realtek audio, webcam ASUS FHD.

## 1. Kết quả đo

| Hạng mục | Kết quả |
|---|---|
| NVENC H.264/HEVC/AV1 | Có trong ffmpeg 8.1.2; encode 1080p30 2 s (testsrc) bằng `h264_nvenc` hết **656 ms** |
| CPU fallback libx264 veryfast | Cùng clip hết **683 ms** |
| Media Foundation `h264_mf` | Có sẵn (fallback không cần ffmpeg libav) |
| dshow capture | Liệt kê được webcam + microphone |
| WASAPI | OS hỗ trợ; chưa chạy loopback test |
| WGC | OS build 26200 > 17763 (WGC từ Windows 10 1803); chưa chạy capture code |

## 2. Quyết định

- **Không chặn G01–G04**: theo G00 §7, SP-07 có thể deferred nếu không cần cho coding MVP.
- **Ma trận khả thi đủ để giữ ước lượng G12 6–12 người-tuần**; rủi ro phần cứng giảm (GPU/audio/webcam hiện diện, encoder chạy thật nhanh hơn realtime).
- **Chưa tuyên bố capability recording nào đã hỗ trợ**. G12 chỉ được đánh dấu đạt sau khi capture WGC/WASAPI chạy thật trên máy chuẩn.

## 3. Việc tiếp theo (G11/G12)

1. Spike WGC window/display capture bằng `windows` crate (`Windows.Graphics.Capture` + D3D11 frame pool).
2. Spike WASAPI loopback + mic (`Win32_Media_Audio`), đo A/V sync.
3. Quyết định đóng gói encoder: NVENC qua ffmpeg sidecar hay libav liên kết; segment MKV → remux MP4.
4. Đo ảnh hưởng GPU memory/CPU khi agent chạy song song với recording.

## 4. Ảnh hưởng ADR

- ADR-011 (bootstrap/deployment): ffmpeg sidecar (nếu chọn) là dependency ngoài, phải có đường tải/kiểm tra phiên bản.
- ADR-013 (verification/controller ownership): `wind-recording/controller` sở hữu capture; không ảnh hưởng G00–G04.

## 5. Cách chạy lại

```powershell
ffmpeg -hide_banner -encoders | findstr nvenc
ffmpeg -hide_banner -f dshow -list_devices true -i dummy
ffmpeg -hide_banner -loglevel error -f lavfi -i testsrc=duration=2:size=1920x1080:rate=30 -c:v h264_nvenc -f null -
```
