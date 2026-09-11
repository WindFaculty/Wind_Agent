# Model Gateway

```text
Agent Runtime
      │
      ▼
Canonical ModelRequest
      │
      ▼
Rust Model Gateway
      │
      ├── Model ID resolution
      ├── Capability validation
      ├── Provider selection
      ├── Provider instance selection
      ├── API key resolution
      ├── Provider request validation
      ├── Pricing
      ├── Quota
      ├── Rate limit
      ├── Retry
      ├── Health
      └── Fallback
             │
             ▼
        Provider Adapter
             │
             ▼
         Provider API
```

Python may provide:

```text
ModelRecommendation {
    preferred_model,
    preferred_capabilities,
    quality_score,
    rationale
}
```

Rust Gateway remains final authority.

## Model Stream Commitment

```text
Request
  │
  ▼
Provider A
  │
  ├── error before first visible token
  │
  ▼
Fallback allowed
  │
  ▼
Provider B
```

BUT:

```text
Provider A
  │
  ▼
first visible token
  │
  ▼
STREAM COMMITTED
  │
  ├── continue Provider A
  │
  └── failure → terminate stream
```

NO:

```text
Provider A tokens
+
Provider B tokens
```
