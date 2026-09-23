# Router API contract

**Owner:** Router service. **Caller:** Runtime/model gateway. **Status:** target
contract for P05.

The Router is the single owner of provider reliability: provider/model
selection, key selection, rate limits, retries, backoff, fallback, circuit
breaker, health, and quota accounting. The runtime sends one logical request
and does not wrap provider calls in a second retry policy.

## Request and response

```rust
struct RouterRequest {
    request_id: RequestId,
    idempotency_key: IdempotencyKey,
    model_policy: ModelPolicy,
    messages: Vec<ModelMessage>,
    tools: Vec<ModelToolSchema>,
    limits: GenerationLimits,
    deadline: Timestamp,
}

struct RouterResponse {
    request_id: RequestId,
    provider_id: ProviderId,
    model_id: ModelId,
    output: ModelOutput,
    usage: Usage,
    attempts: Vec<AttemptSummary>,
}
```

Secrets remain inside the router/provider credential boundary and are never
returned in errors, logs, or response metadata. Tool calls in model output are
proposals; they return through the Capability API and Policy Engine.

## Reliability and error classification

Classify at least rate limit (`429`), server failure (`5xx`), timeout,
connection failure, invalid authentication, context length, malformed request,
and malformed provider response. Retry only bounded transient classes under
the request deadline. Authentication failure disables or quarantines that
credential according to provider rules. Context and malformed-request errors
are not retried unchanged. A rate-limited key may be retried after its wait or
replaced by an independent eligible key. Fallback must respect model policy and
quota identity; multiple API keys do not imply independent quota.

If the upstream may have processed a request but its response was lost, the
router classifies the result as ambiguous and applies a provider-specific
idempotency rule. It does not retry blindly. The final response includes
bounded attempt summaries and the selected provider/model, never key material.

## Scope of network access

Provider network requests originate only through the Router's registered
provider adapter and approved provider domain. General capability code and
process tools do not receive the Router's HTTP client. Browser-owned traffic
uses the Browser Broker and is separately authorized.

## Current state and migration

The audited workspace has an in-process gateway and an optional standalone
router service. Both can currently participate in retry behavior, depending
on configuration. This is a known transition state, not the target. P05
chooses the runtime deployment path, moves reliability ownership to that
Router instance, and proves bounded failover with live OpenRouter and Google
AI Studio requests. The P00 audit made no live provider call.

