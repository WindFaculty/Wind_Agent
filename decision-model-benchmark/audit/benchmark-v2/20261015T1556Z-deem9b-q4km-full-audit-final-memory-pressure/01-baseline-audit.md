# Audit baseline

- Run: `20261015T1556Z-deem9b-q4km-full-audit`; git commit: `375413f591d1045d2643b415ecf6b2c766764f86`.
- Benchmark v2 dùng per-case rows; artifacts cũ được giữ nguyên.
- Các điểm đo được: metric engine dùng một label space theo task; invalid predictions được giữ trong denominator; dataset có nhóm lặp/template.
- Runtime thực tế là llama.cpp server; Rust/WindAgent end-to-end không được thực thi trong benchmark này.
- Chi tiết inventory nằm trong `environment.json`, manifests, raw predictions và historical baseline.
