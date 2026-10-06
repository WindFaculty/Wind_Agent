def rotate_list(values, steps):
    if not values:
        return []
    n=steps%len(values)
    return values[n:]+values[:n]
