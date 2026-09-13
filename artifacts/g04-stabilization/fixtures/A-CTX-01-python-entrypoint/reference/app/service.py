"""Summary statistics used by the production CLI."""


def summarize(values):
    count = len(values)
    total = sum(values)
    if count == 0:
        return {"count": 0, "sum": 0, "mean": None}
    return {"count": count, "sum": total, "mean": round(total / count, 2)}
