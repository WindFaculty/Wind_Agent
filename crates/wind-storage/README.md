# wind-storage (compatibility bridge)

Từ P10 crate này không còn code: SQLite mechanics nằm ở
`wind-platform::database`, repository nằm ở `wind-adapters::persistence`.
Crate chỉ re-export tường minh để caller cũ (`wind_storage::*`) tiếp tục
compile, và sẽ bị xoá ở P13.

## IF YOU NEED TO CHANGE

| IF YOU NEED TO CHANGE | Open |
|---|---|
| SQLite connection / transaction / migration / backup mechanics | `platform/wind-platform/src/database/` |
| Repository / row mapping / SQL | `adapters/wind-adapters/src/persistence/` |
| Old import path (`wind_storage::...`) | `src/lib.rs` (chỉ re-export) |

## Test

```text
cargo test -p wind-storage   # bridge + repository integration suites
```
