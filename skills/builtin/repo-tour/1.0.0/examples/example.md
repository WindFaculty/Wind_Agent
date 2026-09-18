# Example: tour a small crate

Input:

```json
{ "path": "capabilities/memory/wind-memory", "depth": 2 }
```

Output (abridged):

```json
{
  "summary": "A domain-only memory capability with collection, lessons, scoped retrieval and invalidation.",
  "modules": [
    "collection",
    "lessons",
    "retrieval",
    "invalidation"
  ],
  "entry_points": [
    "collection::EvidenceCollector::collect",
    "retrieval::retrieve",
    "invalidation::invalidate"
  ]
}
```
