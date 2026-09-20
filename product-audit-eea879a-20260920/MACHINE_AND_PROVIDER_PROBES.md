# MACHINE_AND_PROVIDER_PROBES — WindAgent WP00

Machine: `LAPTOP-711LLL6F` (Trần Xuân Khoa). Probes run offline on 2026-09-20 (+07). No paid live model requests were made. No key/cookie/secret was read or logged.

---

## 1. OS / hardware

| Item | Value |
|---|---|
| OS | Microsoft Windows 11 Home Single Language |
| Version / build | 10.0.26200 (build 26200) |
| Architecture | 64-bit |
| CPU | Intel Core i7-14650HX — 16 cores / 24 logical |
| RAM | 31.6 GB |
| Model | ASUSTeK ROG Strix G16 G615JMR |
| Last boot | 2026-09-16 05:30:46 (local) |

### GPU

| GPU | Driver | VRAM |
|---|---|---|
| NVIDIA GeForce RTX 5060 Laptop GPU | 610.74 (Win32 driver 32.0.16.1074) | 8151 MiB |
| Intel UHD Graphics (iGPU) | 32.0.101.7076 | — |

`nvidia-smi --query-gpu=name,driver_version,memory.total` → `NVIDIA GeForce RTX 5060 Laptop GPU, 610.74, 8151 MiB`.

### Display / DPI

| Item | Value |
|---|---|
| Primary display (WinForms) | 2048×1280 (working area 2048×1232) |
| Reported video mode (Win32_VideoController) | 2560×1600 × 4294967296 colors |
| DPI | 96 (scale 100% per current session) |

**Implication:** the panel is natively 2560×1600 (16:10), matching the plan's `desktop_1600p60` target profile. The current desktop is running a **2048×1280** logical/effective resolution. WP06/WP07 must measure the real capture surface (monitor physical vs logical) before claiming 1600p60, and must not stretch 16:10 to 16:9 (plan §7.1).

### Disk

| Volume | Free | Total |
|---|---|---|
| C: | 36.7 GB | 337.9 GB |
| D: | 39.1 GB | 585.9 GB |

**Implication:** free space on C: (36.7 GB) is tight for 1080p60 recording (~9 GB/hour at 20 Mb/s, ~27 GB/hour at 60 Mb/s) plus Unreal/Blender caches. WP06 admission must reserve a scratch volume; do not fill the real disk in tests (plan §7.3).

## 2. Toolchain

| Tool | Version |
|---|---|
| rustc | 1.97.1 (8bab26f4f 2026-07-14) |
| cargo | 1.97.1 (c980f4866 2026-06-30) |
| git | 2.55.0.windows.2 |
| Python | 3.12.10 |
| Node | v22.23.1 |

## 3. Installed external tools (probe only; nothing installed)

| Tool | Present | Path / version |
|---|---|---|
| FFmpeg | YES | `…\WinGet\Packages\Gyan.FFmpeg_…\ffmpeg-8.1.2-full_build\bin\ffmpeg.exe` (v8.1.2, gyan.dev full build) |
| ffprobe | YES | same directory (v8.1.2) |
| VS Code | YES | `C:\Users\Admin\AppData\Local\Programs\Microsoft VS Code\Code.exe` v1.137.0 (`code.cmd` on PATH) |
| Microsoft Edge | YES | `C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe` v153.0.4234.32 |
| Blender | YES | `C:\Program Files\Blender Foundation\Blender 4.5` |
| Unreal Engine | NO | no `C:\Program Files\Epic Games` directory |
| Unity | NO | no `C:\Program Files\Unity\Hub\Editor` directory |
| NVIDIA NVENC | YES | via FFmpeg `h264_nvenc`/`hevc_nvenc`/`av1_nvenc` (driver 610.74) |

### FFmpeg encoder availability (probe)

Hardware encoders present: `h264_nvenc`, `hevc_nvenc`, `av1_nvenc`, `h264_qsv`, `hevc_qsv`, `av1_qsv`, `h264_amf`, `hevc_amf`, `av1_amf`, `h264_mf`, `hevc_mf`, `av1_mf`, `h264_d3d12va`, `hevc_d3d12va`, `av1_d3d12va`. Software: `libx264`, `libx265`, `libaom-av1`, `libsvtav1`, `librav1e`. Build flags include `--enable-nvenc --enable-cuvid --enable-amf --enable-libvpl --enable-mediafoundation --enable-d3d12va`.

### External decode oracle test (real, local, cheap)

```
ffmpeg -f lavfi -i testsrc=size=1920x1080:rate=60:duration=3 -c:v h264_nvenc -f mp4 probe_h264_nvenc.mp4   # exit 0
ffprobe … probe_h264_nvenc.mp4  -> codec_name=h264 width=1920 height=1080 r_frame_rate=60/1 nb_frames=180 duration=3.0   # exit 0
ffmpeg -i probe_h264_nvenc.mp4 -f null -                                                                   # decode exit 0
file size 700724 bytes
```

**Conclusion:** the machine can hardware-encode 1080p60 H.264 and a real external decode oracle (ffprobe + full-file ffmpeg decode) is available for WP06 acceptance. WP06 must produce standard container segments that this oracle can decode — today's WSEG byte-container cannot be validated by it (FND-05).

## 4. Session-lock / interactive-session behavior

Not directly exercised this audit (no sleep/lock/reset performed — plan forbids harming real user work). Boot time confirms the machine is an active interactive session. WP08 must test `WAITING_INTERACTIVE_SESSION` behavior on a test profile, not by locking Khoa's live session.

## 5. Provider / credential state (no secrets)

- Config files present under `config/`: `agents.toml`, `logging.toml`, `policy.toml`, `providers.toml`, `sandbox.toml`, `tools.toml`, `wind.toml` (+ `.example` variants, `providers.kira.toml.example`). **Contents were not read**; they may contain secret references; only file names are recorded.
- Workspace state dirs present under `.wind/`: `artifacts, backups, delegation, intelligence, quarantine, runtime, snapshots, state, tmp`. `.wind-openrouter-smoke` also present.
- No `%APPDATA%\WindAgent` directory found.

### Provider capabilities — status

| Item | Status |
|---|---|
| xKiro endpoint / base URL / protocol / catalog / pricing / quota | **UNKNOWN** — no account access; plan explicitly defers to WP02. `:free` suffix is not evidence of zero cost (plan §6.3). |
| Google model / project tier / RPM/TPM/RPD / billing | **UNKNOWN** — no dashboard access; plan forbids inventing a number (plan §6.2). |
| Required model IDs (`deepseek/deepseek-v4.1-flash`, `z-ai/glm-5.3-flash`, `qwen/qwen3.8-omni-flash:free`, `qwen/qwen3.8-max:free`) | No live probe performed (offline-first; no verified bound). Availability/vision/tool support = **UNKNOWN**, to be probed in WP02. |
| Meshy credits | **UNKNOWN** — no credential reference provided; live Meshy acceptance BLOCKED_EXTERNAL. |
| Budget harness | Not present this audit → no paid live requests made. Audit live smoke budget $0.50 (plan Appendix A) unused (LIVE_NOT_RUN). |

## 6. Machine fitness summary for planned profiles

| Profile | Feasibility on this machine | Caveat |
|---|---|---|
| `course_1080p60` (record) | Plausible — RTX 5060 has NVENC H.264 at 1080p60 (proved encode/decode) | WGC capture + muxer not implemented (FND-05); disk C: only 36.7 GB free |
| `desktop_1600p60` (2560×1600) | Panel is natively 2560×1600; current effective mode 2048×1280 | Needs separate soak + display-mode probe; ~1.98× pixel load (plan §7.1) |
| `film_1080p60` (Unreal render) | **BLOCKED_EXTERNAL** | Unreal not installed; no Unreal integration exists (FND-09) |
| Blender asset edit | Tool present (4.5) | No Blender integration exists (FND-09) |
| Unity milestone | **BLOCKED_EXTERNAL** | Unity not installed; only fixture crate exists |

## 7. Unknown / not collected

- Google quota evidence (project alias, tier, RPM/TPM/RPD, reset zone): not available.
- xKiro pricing/quota/base URL: not available.
- Meshy credit balance: not available.
- True capture surface (physical vs logical pixels) and DPI scaling per-monitor: only 96 DPI / 2048×1280 observed in this session; needs a capture-time probe.
