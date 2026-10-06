def median(values):
    if not values:
        return None
    data=sorted(values)
    return data[len(data)//2]
