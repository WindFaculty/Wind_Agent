# Model Gateway

Owner: `wind-model` (`services/router/wind-model/src/`) cho domain, catalog,
routing, streaming và access policy; `wind-router`
(`services/router/wind-router/src/`) là service vận hành vòng đời logical
request; `wind-adapters` (`infrastructure/adapters/wind-adapters/src/providers/`)
là nơi duy nhất implement provider transport.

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

Vận hành: [router_configuration.md](operations/router_configuration.md),
[router-contract.md](architecture/router-contract.md), ADR-015, ADR-016, ADR-017.
