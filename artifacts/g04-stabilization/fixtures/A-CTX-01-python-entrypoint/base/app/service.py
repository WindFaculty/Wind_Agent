"""Summary statistics used by the production CLI."""


def summarize(values):
    count = len(values)
    total = sum(values)
    return {"count": count, "sum": total, "mean": total / count}
