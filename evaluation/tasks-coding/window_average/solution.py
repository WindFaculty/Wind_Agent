def window_average(values, width):
    if width<=0 or width>len(values):
        return []
    return [sum(values[i:i+width])/width for i in range(len(values)-width)]
