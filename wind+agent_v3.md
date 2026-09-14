Tôi đã đọc commit `6eb87f72d9d21ba8536e1bd7058085fd5141303c`. Đây là điểm bắt đầu phù hợp: **P15 đã DONE**, agent loop đã có duplicate suppression, loop detection, verification cache, tool economy và metrics; toàn workspace đạt `482 passed / 0 failed / 2 ignored`.  Ledger cũng đóng P15 hoàn toàn.

Có một điểm tôi sửa lại trong giả định của bạn về `.wind/`: với chính WindAgent thì `.wind/` đã nằm trong `.gitignore`, nên hoàn toàn ổn.  Nhưng khi WindAgent chạy trên repo ngoài mà repo đó **không ignore `.wind/`**, thư mục vẫn hiện là untracked trong `git status` dù bạn không commit. Vì vậy kế hoạch sẽ giữ lựa chọn **`.wind/intelligence/` trong repo**, đồng thời WindAgent tự thêm `.wind/` vào `.git/info/exclude` của repo đó. Đây là local-only, không commit và không làm working tree bẩn.

# Roadmap mới: P16 → P21

Tôi không xem đây là sáu feature rời nhau. Đây là một chuỗi chuyển WindAgent từ:

```text
Model
  ↓
History + Instructions
  ↓
Tools
```

thành:

```text
                         USER TASK
                             │
                             ▼
                       TASK ANALYZER
                   scope + risk + intent
                             │
                             ▼
                      CONTEXT PLANNER
                             │
                 ┌───────────┼───────────┐
                 ▼           ▼           ▼
                L3          L2          L1
          Architecture   Relations      Facts
                 │           │           │
                 └───────────┼───────────┘
                             ▼
                     EVIDENCE RESOLVER
                             │
                             ▼
                       CONTEXT PACK
                             │
                             ▼
                           MODEL
                             │
                             ▼
                       TOOL RUNTIME
                             │
                  observations / changes
                             │
                             ▼
                        WORKING SET
                             │
                             └──────► Context Planner
```

Triết lý từ tài liệu bạn chốt được giữ nguyên: Context Planner chọn `primary + supporting + verification`; L1 là authority cao nhất, L3 chỉ là interpretation; level mix thay đổi theo trạng thái agent. 

| Phase   | Mục tiêu                                 | Kết quả chính                                                          |
| ------- | ---------------------------------------- | ---------------------------------------------------------------------- |
| **P16** | Context Evidence Foundation              | Context có provenance, evidence, semantic unit, working-set contract   |
| **P17** | Code Intelligence L1/L2                  | Persistent index + Tree-sitter Rust + symbol/relation graph            |
| **P18** | L3 + Context Planner                     | Architecture intelligence + scope/risk/confidence router               |
| **P19** | Context Pack & Working Set               | Gom L1/L2/L3/tool observations thành context tối thiểu nhưng đủ        |
| **P20** | Coding Tools & Verification Intelligence | Symbol tools, batch reads, targeted verification, Python language pack |
| **P21** | Closed-loop + Acceptance & Benchmark     | Context ↔ Tools hoàn chỉnh, benchmark nội bộ + external                |

---

# P16 — Context Evidence Foundation

## Mục tiêu

P16 **chưa indexing toàn repo**.

P16 tạo vocabulary và invariant để những phase sau không biến `wind-context` thành một god-module.

Hiện `ContextPort` chỉ nhận instruction, history, current input, limits và trả `messages + token estimate + dropped history`.

Trong khi `wind-context` hiện vẫn ghi rõ semantic compaction, retrieval và provenance module được deferred.

P16 là lúc mở phần deferred đó.

## P16.1 — Evidence vocabulary

Thêm trong:

```text
core/context/wind-context/src/
├── evidence/
│   ├── mod.rs
│   ├── source.rs
│   ├── authority.rs
│   ├── provenance.rs
│   └── evidence.rs
```

Domain:

```rust
Evidence {
    id,
    kind,
    source,
    authority,
    confidence,
    freshness,
    provenance,
    payload,
}
```

Authority phải cố định:

```text
Runtime / verification
        >
Compiler / LSP
        >
Source / AST
        >
Static relation
        >
Architecture inference
        >
LLM inference
```

Nếu chỉ xét intelligence:

```text
L1 > L2 > L3
```

Điều này đúng doctrine mà bạn đã chốt. 

## P16.2 — Provenance bắt buộc

Mọi code evidence phải có tối thiểu:

```text
workspace
path
content_hash

optional:
symbol
range
line_start
line_end

retrieval_reason
source_kind
authority
confidence
```

Không có provenance → không được trở thành authoritative context.

Ví dụ:

```text
Evidence
path = core/agent/.../execution_loop.rs
symbol = CodingLoop::try_complete
hash = e7...
source = source_ast
authority = L1
confidence = 1.0
reason = "task touches completion decision"
```

## P16.3 — Semantic history unit

Đây là thay đổi quan trọng.

Hiện Context xử lý history theo `HistoryMessage`, và token accounting tính từng block gồm text/reasoning/tool-call/tool-result. Context truncation vẫn diễn ra theo message.

Thay bằng:

```text
ContextUnit

├── UserTurn
├── AssistantTurn
├── ToolExchange
│     ├── ToolCall
│     └── ToolResult
├── RuntimeObservation
├── VerificationObservation
└── Summary
```

Invariant:

```text
ToolCall + ToolResult = atomic ContextUnit
```

Không cho compaction tách đôi.

## P16.4 — Working Set contract

Chưa persistence đầy đủ, nhưng domain phải được chốt:

```rust
WorkingSet {
    task,
    active_files,
    active_symbols,
    changed_files,
    observations,
    failed_verifications,
    resolved_questions,
    unresolved_questions,
    hypotheses,
    effect_revision,
}
```

Working Set:

```text
task/session scoped
≠
long-term memory
```

Memory vẫn ngoài scope P16–P21.

## P16.5 — ContextRequest evolution

Không cho Agent biết raw L1/L2/L3.

Từ:

```text
ContextRequest
    instructions
    history
    input
```

tiến thành:

```text
ContextRequest
    task
    agent_state

    instructions
    history

    working_set
    evidence

    input
    limits
```

`agent_state`:

```text
UNDERSTAND
PLAN
IMPLEMENT
VERIFY
REPAIR
```

## P16.6 — P15 ToolEconomy compatibility

P15 hiện có `ToolEconomy` tự tạo một string kiểu:

```text
files: ...
last verification: ...
```

rồi append vào model context.

Không được để hệ thống này tồn tại song song lâu dài.

P16:

```text
ToolEconomy
     ↓
RuntimeObservation
     ↓
WorkingSet
```

Nhưng chưa xóa P15 path ngay.

P16 giữ:

```text
legacy digest rendering
```

để behavior không đổi.

P19 mới cut-over hoàn toàn.

## P16 tests

Phải thêm các acceptance cases:

```text
tool call/result cannot be split
L3 evidence cannot override conflicting L1 evidence
stale hash marks evidence stale
unknown provenance cannot become authoritative
current user input cannot be removed
working set remains task-scoped
same evidence produces deterministic ordering
```

### P16 exit gate

```text
fmt                                  PASS
clippy -D warnings                   PASS
workspace tests                      PASS
architecture tests                   PASS
dependency checker                   PASS
P15 acceptance                       unchanged PASS

evidence conflict tests              PASS
semantic unit tests                  PASS
context deterministic ordering       PASS

protected violations                 0
```

---

# P17 — Code Intelligence L1/L2

Đây là phase lớn nhất về understanding.

## P17.1 — Capability mới

Tạo:

```text
core/intelligence/
├── README.md
├── ARCHITECTURE.md
└── wind-code-intelligence/
    ├── Cargo.toml
    └── src/
        ├── domain/
        ├── query/
        ├── ranking/
        ├── graph/
        ├── snapshot/
        └── language/
```

Workspace root thêm:

```text
core/intelligence/wind-code-intelligence
```

Hiện workspace chưa có intelligence capability.

Capability owner là:

```text
Code Intelligence
```

không phải Context.

Phân quyền:

```text
Code Intelligence
    = repo facts + relations + architecture knowledge

Context
    = decide which knowledge enters model

Agent
    = execute task

Tools
    = explicit model-accessible actions
```

---

## P17.2 — Core không được sở hữu filesystem/database mechanics

`wind-code-intelligence` chứa domain semantics.

Implementation nằm:

```text
adapters/wind-adapters/src/intelligence/
├── index/
├── parser/
├── persistence/
└── workspace/
```

Như vậy core không phụ thuộc SQLite/OS.

### Persistent index

```text
repo/
└── .wind/
    └── intelligence/
        ├── index.db
        ├── metadata.json
        └── schema-version
```

Không commit.

Git repo ngoài:

```text
.git/info/exclude
```

WindAgent đảm bảo có:

```text
.wind/
```

với marker để không duplicate.

---

# P17.3 — L1 index

L1 lưu **facts**, không inference:

```text
Workspace
Package
Module
File
Symbol
Import
Test
Config
Documentation
```

File record:

```text
path
language
content_hash
size
modified fingerprint
parse_status
```

Symbol record:

```text
symbol_id
kind
name
qualified_name
path
byte_range
line_range
signature
parent
visibility
```

Rust phase đầu tiên:

```text
crate
module
struct
enum
trait
impl
fn
const/static
type alias
macro
```

---

# P17.4 — Tree-sitter Rust

Tree-sitter dùng làm deterministic parser.

Không dùng LLM để tạo L1.

Pipeline:

```text
workspace scan
      ↓
content hash
      ↓
changed?
 ┌────┴────┐
 no       yes
 │          │
skip     parse
            ↓
         symbols
            ↓
         relations
            ↓
       atomic index update
```

## Invalidation

Chọn đúng quyết định của bạn:

```text
content hash
```

không:

```text
mtime
git SHA
```

vì dirty workspace cũng phải được hiểu.

---

# P17.5 — L2 relation graph

Edges:

```text
defines
contains
imports
implements
references
calls
tested_by
depends_on
```

Graph query:

```text
definition(symbol)
references(symbol)
callers(symbol)
callees(symbol)

imports(file)
dependents(file)

tests_for(symbol/file)

dependency_path(A, B)
neighbors(symbol, depth)
```

Không semantic embedding.

---

# P17.6 — Incremental indexing

Không rebuild toàn repo mỗi turn.

State:

```text
old hash == new hash
    → retain index

old hash != new hash
    → reparse file
    → remove stale nodes/edges
    → insert new nodes/edges

file deleted
    → remove nodes

file created
    → parse
```

Acceptance:

```text
touch without content change → zero reparse
1 file edit                 → exactly 1 file reparse
symbol rename               → stale symbol disappears
dirty workspace             → index reflects dirty source
restart                     → index reused
corrupt index               → deterministic rebuild
```

---

# P17.7 — README-first architecture support

Đây là phần đặc biệt phù hợp với WindAgent.

Indexer nhận diện:

```text
README.md
ARCHITECTURE.md
Cargo.toml
module layout
architecture routing tables
```

Nhưng:

```text
README facts
≠
source facts
```

Architecture docs có authority thấp hơn source.

P14 hiện đã chứng minh repo route tốt trong budget ≤6 file / ≤2000 LOC; P17 phải dùng chính P14 cases làm regression corpus.

### P17 exit gate

Ngoài gate chung:

```text
index full build deterministic
incremental update deterministic

Rust symbol precision              ≥ 98%
Rust definition lookup             100% acceptance corpus
stale symbol rate                  0
hash invalidation tests            PASS

P14 routing                        8/8 unchanged
```

Không benchmark model tại đây.

---

# P18 — L3 Architecture + Context Planner

Đây là phase biến raw index thành intelligence.

Triết lý:

```text
L3 tells WHERE
L2 tells WHAT CONNECTS
L1 tells WHAT IS TRUE
```

## P18.1 — Task Analyzer

Trong `wind-context`:

```text
src/planner/
├── task.rs
├── intent.rs
├── scope.rs
├── risk.rs
└── plan.rs
```

Scope:

```text
S0 symbol
S1 file
S2 component
S3 subsystem
S4 cross-system
```

Đúng model bạn đã chốt trong tài liệu. 

---

# P18.2 — Risk model

Risk không phải LLM free-form score.

Các dimension:

```text
blast_radius
state_mutation
persistence
external_interface
concurrency
security
migration
```

Sinh:

```rust
RiskProfile
```

chứ không chỉ một float.

Ví dụ:

```text
README typo
mutation=false
risk low

TurnRepository CAS
concurrency=true
persistence=true
state_mutation=true
risk high
```

Risk cao → mandatory L1 verification.

---

# P18.3 — Need scoring

Planner tính:

```text
Need(L1)
Need(L2)
Need(L3)
```

Không trả:

```text
level = L2
```

mà trả:

```rust
RetrievalPlan {
    primary,
    supporting,
    verification,
    targets,
    depth,
    budget,
}
```

Ví dụ:

```text
Refactor ContextPort

scope = S3
risk = high

primary:
  L3 + L2

supporting:
  docs

verification:
  targeted L1
```

---

# P18.4 — L3 deterministic architecture

Trước hết derive từ:

```text
README routing
ARCHITECTURE docs
package/module boundaries
Cargo dependencies
symbol clusters
call relations
```

Entity:

```text
Capability
Subsystem
Responsibility
Boundary
Flow
EntryPoint
Invariant
```

Ví dụ WindAgent:

```text
Agent
   ↓
Context
   ↓
Model

Agent
   ↓
Tooling
   ↓
Adapters
   ↓
Platform
```

---

# P18.5 — Hybrid LLM interpretation

Bạn chọn `3B`.

LLM chỉ được chạy trên **deterministic evidence**.

Không:

```text
repo → LLM → architecture truth
```

Mà:

```text
L1/L2
  ↓
bounded evidence
  ↓
LLM interpretation
  ↓
L3 hypothesis
  ↓
provenance + confidence
```

Ví dụ:

```text
kind = ArchitectureInference
confidence = 0.84
authority = L3
source = llm_interpretation
evidence = [edge17, edge31, README#section...]
```

Nếu không có supporting evidence:

```text
reject inference
```

---

# P18.6 — Conflict Resolver

Case:

```text
ARCHITECTURE.md:
A belongs to subsystem X

source/call graph:
A now belongs to Y
```

Result:

```text
L1/L2 wins

L3:
stale / conflicted
```

Không silently merge.

---

# P18.7 — Dynamic state mix

Theo state machine bạn đã chọn: 

```text
UNDERSTAND
  L3 + L2

PLAN
  L3 + L2

IMPLEMENT
  L2 + L1

VERIFY
  L1 + L2

failure
  expand L2

architectural surprise
  refresh L3
```

### P18 exit gate

```text
8 P14 cases:
primary capability correct          8/8

architecture conflicts:
L1/L2 wins                          100%

high-risk mutation:
L1 verification required            100%

planner deterministic input:
same facts → same plan               PASS

LLM L3 without evidence:
rejected                             PASS
```

---

# P19 — Context Pack + Durable Working Set

P18 biết cái gì cần lấy.

P19 quyết định **model thực sự nhìn thấy gì**.

Đây là phase “gom intelligence”.

## P19.1 — Context Pack

Không gửi:

```text
=== L3 dump ===
...
=== L2 dump ===
...
=== L1 dump ===
...
```

Sinh:

```text
Task

Relevant architecture
Relevant flow
Primary implementation

Important symbols

Affected dependencies

Changed state

Failed verification

Invariants

Open questions

Evidence
```

Ví dụ:

```text
TASK
Fix duplicate tool execution

CAPABILITY
Agent Runtime

FLOW
Model response
 → Tool step
 → Duplicate policy
 → Tool dispatch

PRIMARY IMPLEMENTATION
execution/duplicate_calls.rs
execution/tool_step.rs

INVARIANT
Effectful calls may never be suppressed.

CURRENT STATE
read_file bug.rs already succeeded.

VERIFICATION
p15 duplicate acceptance test passed.

EVIDENCE
...
```

Model nhận một representation đã gom.

---

# P19.2 — Minimum Sufficient Context

Planner có:

```text
candidate evidence
```

Selector rank theo:

```text
authority
task relevance
scope relevance
freshness
risk relevance
novelty
token cost
```

Context budget được chia:

```text
instructions
task
architecture
relations
source
working set
history
safety reserve
```

Không cho history cũ ăn hết source budget.

---

# P19.3 — Durable Working Set

Persist:

```text
task ID
active files
active symbols
changed files
last seen hashes
verification state
unresolved questions
```

Không persist speculative LLM reasoning như fact.

Hypothesis phải luôn:

```text
hypothesis=true
confidence
evidence refs
```

Restart:

```text
session resumes
    ↓
load working set
    ↓
validate current hashes
    ↓
invalidate stale entries
    ↓
continue
```

---

# P19.4 — Absorb ToolEconomy

Đây là cut-over.

P15:

```text
ToolEconomy → string digest → prompt
```

P19:

```text
Tool execution
      ↓
structured observation
      ↓
WorkingSet
      ↓
ContextPack
```

Sau parity tests, direct `ToolEconomy::take_digest()` prompt injection được xóa.

`ToolEconomy` có thể:

```text
A. biến mất
```

hoặc trở thành:

```text
WorkingSetTracker
```

Tôi nghiêng **rename/re-home**, không giữ hai ownership.

Hiện P15 digest chỉ chứa file + verification nên không nên trở thành một context subsystem thứ hai.

---

# P19.5 — Deterministic compaction

Thứ tự:

```text
remove duplicated evidence
        ↓
collapse repeated tool observations
        ↓
compact resolved history
        ↓
preserve active decisions
        ↓
preserve failing verification
        ↓
preserve current source evidence
```

LLM summary chưa là primary path.

LLM summarization chỉ khi deterministic compaction không đủ.

Và summary phải mang provenance tới source units.

### P19 exit gate

Đo:

```text
wrong-context acceptance           100%
tool call/result pairing           100%
stale evidence in ContextPack      0

P14 navigation:
primary files                      ≤ 6 target
context LOC                        ≤ 2000 target

duplicate context evidence         < 5%
```

Không ép ≤2000 LOC cho mọi coding task; P14 budget dùng làm locality baseline, không trở thành luật tuyệt đối.

---

# P20 — Coding Tools + Verification Intelligence

Đây là lúc nâng tool.

Tôi không khuyên làm `rename_symbol` trước.

Lý do: hiện mutation layer đã có hash precondition và patch semantics khá an toàn. Chất lượng code hiện thiếu **đọc đúng và verify đúng** hơn là thiếu cách write code.

## P20.1 — Intelligence tools

Builtin mới:

```text
repository_tree

grep_text

find_symbol
read_symbol
find_definition
find_references

callers
callees

dependency_path

find_tests
```

Tool không tự parse repo.

Nó query Code Intelligence.

---

# P20.2 — Batch reads

Thêm:

```text
read_files
```

Input:

```text
files:
  - path
    optional range/symbol
```

Read-only call được parallelize.

Result ordering deterministic theo request index.

Model có thể một round:

```text
read symbol A
read symbol B
read tests C
```

thay vì 3–5 model round trips.

---

# P20.3 — Tool result provenance

Mỗi read result:

```text
path
range
hash
symbol
truncated
artifact
```

Observation đi thẳng về Working Set.

Không cần model tự kể lại:

> Tôi đã đọc file X.

Runtime biết fact này.

---

# P20.4 — Verification intelligence

Tools:

```text
diagnostics
format_changed

compile_target

run_targeted_tests

lint_changed

verify_diff
```

Planner chọn verification dựa trên graph:

```text
changed symbol
      ↓
tested_by edges
      ↓
dependent module
      ↓
targeted verification plan
```

Fallback:

```text
path/name heuristic
```

---

# P20.5 — Automatic verification policy

Mode:

```text
Auto
Ask
Manual
```

Default:

```text
Auto
```

cho read-only deterministic verification.

Ví dụ:

```text
Rust file changed
   ↓
rustfmt/check
   ↓
targeted tests
```

Không auto chạy arbitrary destructive command.

---

# P20.6 — Python language pack

P17 chỉ cần Rust để engine trưởng thành trên WindAgent.

Trước external benchmark, thêm:

```text
Tree-sitter Python
Python symbol model
imports
class/functions
references where statically resolvable
pytest test mapping
```

L1/L2 schema không đổi.

Đây là bằng chứng rằng architecture thực sự language-agnostic.

TypeScript/Java để sau P21.

---

# P20.7 — Mutation tools

Giữ:

```text
write_file
edit_file
apply_patch
```

làm primary.

Chỉ thêm:

```text
preview_patch
```

trước.

`rename_symbol`, AST rewrite chỉ làm nếu benchmark cho thấy nhu cầu.

Tôi cố ý không biến P20 thành IDE engine.

### P20 exit gate

```text
find definition accuracy             ≥ 98%
references precision                 ≥ 95%

batch read order deterministic       PASS
batch mutation                       prohibited

targeted test recall                 ≥ 90%
verification after mutation          100%

stale write protection               unchanged PASS
protected-file violations            0
```

---

# P21 — Closed-loop Coding Intelligence

P21 nối toàn bộ phần trên vào actual coding loop.

## Runtime flow

```text
USER TASK
   │
   ▼
Task Analyzer
   │
   ▼
Context Planner
   │
   ▼
L3 + L2 initial understanding
   │
   ▼
Evidence Resolver
   │
   ▼
Context Pack
   │
   ▼
MODEL
   │
   ├──────────────┐
   ▼              │
Tool Calls        │
   │              │
   ▼              │
Tool Runtime      │
   │              │
   ▼              │
Observation       │
   │              │
   ▼              │
Working Set       │
   │              │
   ▼              │
Context Rebuild ──┘
   │
   ▼
MODEL
   │
   ▼
Mutation
   │
   ▼
Verification Planner
   │
   ▼
Compile / Lint / Tests
   │
   ▼
passed?
 ┌─┴───────────────┐
 no                yes
 │                  │
 ▼                  ▼
REPAIR            COMPLETE
 │
 ▼
Expand L1/L2
 │
 architecture contradiction?
 │
 yes
 ▼
refresh L3
```

---

# P21.1 — Context rebuild

Theo lựa chọn trước:

P16–P20:

```text
deterministic rebuild
```

P21 có thể thêm:

```text
ContextDelta
```

nhưng chỉ optimization.

Truth vẫn là:

```text
reconstructible full ContextPack
```

Nếu incremental cache mất:

```text
rebuild
```

phải cho cùng semantic output.

---

# P21.2 — Anti-hallucination gates

Một coding mutation không được dispatch nếu planner chưa có:

```text
target identified
current hash/freshness known
relevant L1 evidence
risk classification
```

High-risk mutation thêm:

```text
L2 impact analysis
```

Cross-system:

```text
L3 architecture context
+
L2 impact
+
L1 verification
```

Đây là enforcement của:

> “Dùng level cao để định hướng, level thấp để xác nhận.”

---

# P21.3 — Internal acceptance suite

Tôi đề xuất khoảng **24 task** trên chính WindAgent:

| Category                      | Số task |
| ----------------------------- | ------: |
| Local bug                     |       4 |
| Multi-file bug                |       4 |
| New feature                   |       4 |
| Refactor                      |       4 |
| Architecture/cross-capability |       4 |
| Regression/debug              |       4 |

Các case phải bao gồm:

```text
wrong architecture doc
stale index
dirty file
rename symbol
cross-capability flow
failed test repair
provider-side bug
context/history bug
tool runtime bug
security/protected path
restart during task
large tool result
```

---

# P21.4 — Metrics

Đây mới là gate quality.

Không chỉ token.

Đo:

```text
Task success

First-patch compile rate

First-patch test rate

File localization precision

Symbol localization precision

Relevant-context ratio

Irrelevant-context ratio

Context tokens/task

Tool calls/task

Duplicate reads/task

L1/L2/L3 expansion count

Stale evidence incidents

Unsupported architectural claims

Repair rounds

Protected-file violations

Wall time

Input/output tokens
```

Hai metric tôi đặc biệt coi trọng:

```text
Unsupported architectural claims = 0

Mutation based on stale L1 evidence = 0
```

---

# P21.5 — External benchmark cuối

Bạn chọn **C: chỉ benchmark external ở cuối**.

Tôi đồng ý.

Thứ tự:

```text
P16
 ↓
P17
 ↓
P18
 ↓
P19
 ↓
P20
 ↓
P21 internal acceptance
 ↓
External benchmark
```

Không chạy SWE/Terminal mỗi phase vì dễ tối ưu lệch benchmark thay vì xây đúng architecture.

### External campaign

Tôi đề xuất:

```text
Terminal-Bench 2.x
10–20 selected tasks

+

SWE-bench
10–20 selected Python tasks
```

Cùng model/provider/config.

So sánh:

```text
P15 baseline
vs
P21 intelligence runtime
```

Chúng ta không cần benchmark toàn bộ dataset ngay.

Mục tiêu đầu tiên là chứng minh:

```text
success ↑
first-patch success ↑
duplicate reads ↓
irrelevant context ↓
repair rounds ↓
```

mà:

```text
protected violation = 0
architecture hallucination ↓
```

---

# Dependency architecture cuối P21

Tôi muốn dependency giữ dạng:

```text
                         wind-agent
                            │
                            │ ContextPort
                            ▼
                         adapters
                            │
                            ▼
                        wind-context
                            │
                       reader/query port
                            ▼
                         adapters
                            │
              ┌─────────────┴─────────────┐
              ▼                           ▼
    wind-code-intelligence          wind-workspace
              │
              ▼
       facts / relations
```

Không cho:

```text
wind-agent
   ↓
wind-code-intelligence
```

Agent **không được trực tiếp xây context**.

Cũng không cho:

```text
Tool
  ↓
Context internals
```

Tool chỉ trả structured result/observation.

Context quyết định result nào còn cần model thấy.

Điều này tiếp tục đúng ownership hiện tại: Agent đang chỉ biết `ContextPort`, còn adapter mới map sang `wind-context`.

---

# Thứ tự triển khai thực tế

```text
6eb87f72  ← P15 baseline
   │
   ▼
P16
Evidence + provenance
Semantic ContextUnit
WorkingSet contract
ContextPort expansion
   │
   ▼
P17
wind-code-intelligence
.wind/intelligence
Tree-sitter Rust
L1 facts
L2 graph
incremental indexing
   │
   ▼
P18
Task analyzer
Scope / risk
L3 deterministic
LLM L3 interpretation
Context Planner
Evidence resolver
   │
   ▼
P19
Context Pack
Minimum sufficient context
Durable Working Set
Compaction
ToolEconomy absorption
   │
   ▼
P20
Symbol/query tools
read_files
targeted verification
Auto/Ask/Manual
Python language pack
   │
   ▼
P21
Closed loop integration
anti-hallucination gates
24-task internal acceptance
Terminal-Bench subset
SWE-bench subset
```

## Một nguyên tắc tôi sẽ không thay đổi trong toàn bộ P16–P21

P15 đã đặt priority:

```text
1. protected-file safety
2. correctness
3. completion correctness
4. fewer duplicate calls
5. latency
```

P16–P21 nên mở rộng nó thành:

```text
1. source/runtime truth
2. security
3. correctness
4. architecture fidelity
5. verification
6. context precision
7. tool economy
8. token economy
9. latency
```

Tức là **không giảm token bằng cách làm agent biết ít hơn**. Mục tiêu là làm nó **đọc ít hơn nhưng biết đúng hơn**.

Với roadmap này, tôi cho rằng **P16 nên bắt đầu ngay từ commit `6eb87f72...`**, và không cần thêm phase “chuẩn bị” nào ở giữa.
