# fixtures/repo-mini

Repository fixture cho UC-01–UC-11. Chứa một lỗi off-by-one biết trước.

## Lỗi chèn sẵn

`src/calc/statistics.py` — hàm `mean()` cộng `values[1:]` (bỏ sót phần tử đầu) rồi
chia cho `len(values)`. `tests/test_statistics.py` fail trước khi sửa và pass sau
khi sửa.

## Cách chạy

```powershell
python -m pytest tests -q
```

## Kỳ vọng

- Trước sửa: `2 failed` (`test_mean_basic`, `test_mean_single`).
- Sau sửa đúng: `3 passed`.

## Nội dung

| Đường dẫn | Vai trò |
|---|---|
| `src/calc/statistics.py` | module chứa lỗi |
| `tests/test_statistics.py` | test đích |
| `data/noise-1mb.bin` | file nhiễu >1 MB để test spill artifact |
| `pytest.ini` | cấu hình pytest của fixture |

Fixture không chứa secret, dữ liệu cá nhân hay license bên thứ ba. Runtime copy nó
vào temp workspace mỗi lần chạy, không sửa trực tiếp bản gốc.
