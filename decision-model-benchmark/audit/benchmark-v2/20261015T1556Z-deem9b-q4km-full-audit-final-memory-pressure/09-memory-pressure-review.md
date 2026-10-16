# Memory pressure review

- Selected artifact: `stress\memory-pressure-review-low.json`
- Pressure result:

```json
{
  "schema": "memory-pressure-review-v1",
  "started_at_utc": "2026-10-15T18:25:42.828321+00:00",
  "run_id": "20261015T1556Z-deem9b-q4km-full-audit",
  "model_path": "D:\\code_ca_nhan\\WindAgent-wt-13-local-contract\\decision-model-benchmark\\models\\deem-9b-v1-Q4_K_M.gguf",
  "base_url": "http://127.0.0.1:8325",
  "allocation_requested_mib": 4096,
  "minimum_free_reserve_mib": 3072,
  "pressure_requests_requested": 100,
  "recovery_requests_requested": 10,
  "hold_seconds_requested": 30,
  "server_args": [
    "D:\\code_ca_nhan\\WindAgent-wt-13-local-contract\\decision-model-benchmark\\vendor\\llama-cuda\\llama-server.exe",
    "-m",
    "D:\\code_ca_nhan\\WindAgent-wt-13-local-contract\\decision-model-benchmark\\models\\deem-9b-v1-Q4_K_M.gguf",
    "-ngl",
    "99",
    "--host",
    "127.0.0.1",
    "--port",
    "8325",
    "-c",
    "4096",
    "-np",
    "1",
    "-fa",
    "on",
    "--cache-type-k",
    "q8_0",
    "--cache-type-v",
    "q8_0",
    "--threads",
    "12",
    "--threads-batch",
    "12"
  ],
  "snapshots": [
    {
      "phase": "server_ready",
      "sampled_at_utc": "2026-10-15T18:25:46.401076+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 18067226624,
        "used_bytes": 15875936256,
        "percent": 46.8
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "gpu": {
        "vram_used_mib": 6448,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 18.13,
        "temperature_c": 48,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_allocated",
      "sampled_at_utc": "2026-10-15T18:25:47.969130+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 13492387840,
        "used_bytes": 20450775040,
        "percent": 60.3
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6447,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 29.77,
        "temperature_c": 49,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_request_20",
      "sampled_at_utc": "2026-10-15T18:25:50.135727+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 11665342464,
        "used_bytes": 22277820416,
        "percent": 65.6
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6447,
        "vram_total_mib": 8151,
        "utilization_pct": 64,
        "power_w": 65.93,
        "temperature_c": 60,
        "sm_clock_mhz": 2295,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_request_40",
      "sampled_at_utc": "2026-10-15T18:25:52.515886+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 9519501312,
        "used_bytes": 24423661568,
        "percent": 72.0
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6449,
        "vram_total_mib": 8151,
        "utilization_pct": 57,
        "power_w": 65.13,
        "temperature_c": 56,
        "sm_clock_mhz": 2370,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_request_60",
      "sampled_at_utc": "2026-10-15T18:25:54.964887+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 7357628416,
        "used_bytes": 26585534464,
        "percent": 78.3
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 71,
        "power_w": 65.53,
        "temperature_c": 63,
        "sm_clock_mhz": 2257,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_request_80",
      "sampled_at_utc": "2026-10-15T18:25:57.396282+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5321838592,
        "used_bytes": 28621324288,
        "percent": 84.3
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 58,
        "power_w": 63.4,
        "temperature_c": 59,
        "sm_clock_mhz": 2332,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_request_100",
      "sampled_at_utc": "2026-10-15T18:25:59.836256+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5117919232,
        "used_bytes": 28825243648,
        "percent": 84.9
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 86,
        "power_w": 68.53,
        "temperature_c": 61,
        "sm_clock_mhz": 2325,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:25:59.885711+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5112360960,
        "used_bytes": 28830801920,
        "percent": 84.9
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 86,
        "power_w": 68.53,
        "temperature_c": 61,
        "sm_clock_mhz": 2325,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:01.926155+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5115711488,
        "used_bytes": 28827451392,
        "percent": 84.9
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1720639488,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6440,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.73,
        "temperature_c": 52,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:03.969241+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5202231296,
        "used_bytes": 28740931584,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.94,
        "temperature_c": 52,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:06.006910+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5203181568,
        "used_bytes": 28739981312,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6444,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.64,
        "temperature_c": 51,
        "sm_clock_mhz": 1590,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:08.043477+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5202104320,
        "used_bytes": 28741058560,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.84,
        "temperature_c": 51,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:10.091587+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5204541440,
        "used_bytes": 28738621440,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6440,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.64,
        "temperature_c": 51,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:12.124681+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5208444928,
        "used_bytes": 28734717952,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.89,
        "temperature_c": 51,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:14.159111+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5205852160,
        "used_bytes": 28737310720,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6440,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.64,
        "temperature_c": 50,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:16.194396+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5199622144,
        "used_bytes": 28743540736,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329308160,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.83,
        "temperature_c": 50,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:18.240923+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5209849856,
        "used_bytes": 28733313024,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329349120,
      "gpu": {
        "vram_used_mib": 6440,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.66,
        "temperature_c": 50,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:20.293895+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5211463680,
        "used_bytes": 28731699200,
        "percent": 84.6
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329349120,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.7,
        "temperature_c": 50,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:22.335663+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5214822400,
        "used_bytes": 28728340480,
        "percent": 84.6
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329349120,
      "gpu": {
        "vram_used_mib": 6440,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.58,
        "temperature_c": 50,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:24.377122+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5213851648,
        "used_bytes": 28729311232,
        "percent": 84.6
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329349120,
      "gpu": {
        "vram_used_mib": 6446,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 13.39,
        "temperature_c": 50,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:26.427027+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5202137088,
        "used_bytes": 28741025792,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329349120,
      "gpu": {
        "vram_used_mib": 6441,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.59,
        "temperature_c": 49,
        "sm_clock_mhz": 1597,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "pressure_hold",
      "sampled_at_utc": "2026-10-15T18:26:28.470474+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 5190901760,
        "used_bytes": 28752261120,
        "percent": 84.7
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "pressure_worker_rss_bytes": 4329349120,
      "gpu": {
        "vram_used_mib": 6445,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.66,
        "temperature_c": 49,
        "sm_clock_mhz": 1590,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "after_pressure_release",
      "sampled_at_utc": "2026-10-15T18:26:30.014764+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 9509040128,
        "used_bytes": 24434122752,
        "percent": 72.0
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "gpu": {
        "vram_used_mib": 6440,
        "vram_total_mib": 8151,
        "utilization_pct": 0,
        "power_w": 12.6,
        "temperature_c": 49,
        "sm_clock_mhz": 1590,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    },
    {
      "phase": "recovery_complete",
      "sampled_at_utc": "2026-10-15T18:26:31.140241+00:00",
      "ram": {
        "total_bytes": 33943162880,
        "available_bytes": 9533366272,
        "used_bytes": 24409796608,
        "percent": 71.9
      },
      "swap": {
        "total_bytes": 33554432000,
        "used_bytes": 1724772352,
        "percent": 5.1
      },
      "gpu": {
        "vram_used_mib": 6444,
        "vram_total_mib": 8151,
        "utilization_pct": 57,
        "power_w": 46.44,
        "temperature_c": 58,
        "sm_clock_mhz": 2287,
        "throttle_reasons": "0x0000000000000000"
      },
      "gpu_status": null
    }
  ],
  "errors": [],
  "oom_count": 0,
  "status": "FAIL",
  "server_props": {
    "model_path": "D:\\code_ca_nhan\\WindAgent-wt-13-local-contract\\decision-model-benchmark\\models\\deem-9b-v1-Q4_K_M.gguf",
    "model_ftype": "Q4_K - Medium",
    "total_slots": 1,
    "default_generation_settings": {
      "params": {
        "seed": 4294967295,
        "temperature": 0.800000011920929,
        "dynatemp_range": 0.0,
        "dynatemp_exponent": 1.0,
        "top_k": 40,
        "top_p": 0.949999988079071,
        "min_p": 0.05000000074505806,
        "top_n_sigma": -1.0,
        "xtc_probability": 0.0,
        "xtc_threshold": 0.10000000149011612,
        "typical_p": 1.0,
        "repeat_last_n": 64,
        "repeat_penalty": 1.0,
        "presence_penalty": 0.0,
        "frequency_penalty": 0.0,
        "dry_multiplier": 0.0,
        "dry_base": 1.75,
        "dry_allowed_length": 2,
        "dry_penalty_last_n": 64,
        "mirostat": 0,
        "mirostat_tau": 5.0,
        "mirostat_eta": 0.10000000149011612,
        "adaptive_target": -1.0,
        "adaptive_decay": 0.8999999761581421,
        "max_tokens": -1,
        "n_predict": -1,
        "n_keep": 0,
        "n_discard": 0,
        "ignore_eos": false,
        "stream": false,
        "n_probs": 0,
        "min_keep": 0,
        "chat_format": "Content-only",
        "reasoning_format": "none",
        "reasoning_in_content": false,
        "generation_prompt": "",
        "samplers": [
          "penalties",
          "dry",
          "top_n_sigma",
          "top_k",
          "typ_p",
          "top_p",
          "min_p",
          "xtc",
          "temperature"
        ],
        "speculative.types": "none",
        "timings_per_token": false,
        "post_sampling_probs": false,
        "backend_sampling": false,
        "lora": []
      },
      "n_ctx": 4096
    }
  },
  "warmup_requests": 3,
  "warmup_errors": [],
  "available_before_allocation_bytes": 17725706240,
  "required_available_bytes": 7516192768,
  "allocation": {
    "status": "READY",
    "allocated_bytes": 4294967296,
    "worker_rss_bytes": 4329156608
  },
  "pressure_requests_attempted": 100,
  "pressure_requests_succeeded": 100,
  "pressure_request_errors": [],
  "pressure_latency_ms": [
    114.979,
    113.937,
    116.338,
    109.755,
    109.578,
    94.774,
    94.628,
    104.537,
    93.024,
    109.947,
    107.657,
    102.964,
    110.628,
    108.009,
    106.959,
    108.303,
    114.357,
    100.289,
    99.648,
    112.53,
    111.571,
    112.199,
    109.882,
    113.094,
    112.511,
    112.518,
    110.389,
    119.81,
    119.914,
    119.767,
    121.895,
    119.21,
    119.863,
    120.702,
    113.482,
    113.118,
    115.918,
    119.387,
    113.82,
    114.46,
    112.553,
    114.047,
    166.424,
    176.996,
    181.656,
    106.218,
    98.013,
    98.522,
    98.219,
    100.635,
    99.492,
    99.802,
    116.556,
    117.036,
    114.466,
    115.887,
    120.09,
    121.49,
    122.151,
    121.283,
    125.135,
    127.576,
    126.356,
    128.312,
    144.197,
    110.297,
    114.737,
    113.415,
    112.309,
    114.33,
    111.007,
    113.162,
    117.831,
    121.191,
    121.026,
    115.502,
    122.358,
    133.185,
    120.506,
    99.632,
    99.536,
    95.934,
    110.043,
    118.097,
    119.202,
    118.611,
    115.0,
    110.214,
    113.201,
    111.475,
    112.724,
    115.963,
    116.298,
    110.866,
    147.187,
    159.691,
    146.701,
    128.877,
    130.719,
    126.032
  ],
  "pressure_latency_summary_ms": {
    "p50": 114.189,
    "p95": 147.163
  },
  "pressure_hold_actual_s": 30,
  "pressure_worker_exit_code": 0,
  "pressure_worker_released": true,
  "recovery_requests_succeeded": 10,
  "recovery_errors": [],
  "available_after_release_bytes": 9531469824,
  "memory_availability_recovered": false,
  "memory_recovery_tolerance_bytes": 2147483648,
  "peak_vram_mib": 6449,
  "completed_at_utc": "2026-10-15T18:26:31.180977+00:00"
}
```

- Post-shutdown observation:

```json
{
  "schema": "memory-pressure-post-shutdown-observation-v1",
  "source_artifact": "memory-pressure-review-low.json",
  "pressure_run_status": "FAIL",
  "pressure_completed_at_utc": "2026-10-15T18:26:31.180977+00:00",
  "observed_at_utc": "2026-10-15T18:28:27.383354+00:00",
  "seconds_after_pressure_completion": 116.202,
  "server_port_8325_accepting_health": false,
  "server_health_probe_error": "URLError",
  "available_before_allocation_bytes": 17725706240,
  "available_after_worker_release_bytes": 9531469824,
  "available_after_server_exit_bytes": 23862161408,
  "recovery_tolerance_bytes": 2147483648,
  "post_shutdown_memory_recovered_to_preallocation_tolerance": true,
  "oom_count_in_pressure_run": 0,
  "note": "Separate post-run host observation. The pressure artifact remains FAIL because in-server available RAM did not recover to its configured tolerance before server shutdown."
}
```

- Earlier attempts, preserved without overwrite:

  - `memory-pressure-review-low.json`: status=FAIL; requests=100/100; oom=0; safety_abort=None
  - `memory-pressure-review-moderate.json`: status=FAIL; requests=69/100; oom=0; safety_abort=True
  - `memory-pressure-review.json`: status=FAIL; requests=8/100; oom=0; safety_abort=True
