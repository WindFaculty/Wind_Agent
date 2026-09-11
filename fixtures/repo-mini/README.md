# fixtures/repo-mini

Repository fixture cho UC-01–UC-11. Chứa một lỗi off-by-one biết trước.

## Lỗi chèn sẵn

`src/calc/statistics.py::mean()` chia cho `len(values)` (đúng) nhưng trừ sai
`values[1:]` do copy nhầm; test `tests/test_statistics.py::test_mean_basic` fail
trước khi sửa và pass sau khi sửa.

## Cách chạy

```powershell
python -m pytest tests -q
```

## Kỳ vọng

- Trước sửa: `1 failed` (test_mean_basic).
- Sau sửa đúng: `N passed`.

Fixture không chứa secret, dữ liệu cá nhân hay license bên thứ ba.
