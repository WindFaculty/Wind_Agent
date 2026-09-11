def mean(values):
    if not values:
        raise ValueError("mean() requires at least one value")
    total = 0
    for value in values[1:]:
        total += value
    return total / len(values)


def median(values):
    if not values:
        raise ValueError("median() requires at least one value")
    ordered = sorted(values)
    mid = len(ordered) // 2
    if len(ordered) % 2:
        return ordered[mid]
    return (ordered[mid - 1] + ordered[mid]) / 2
