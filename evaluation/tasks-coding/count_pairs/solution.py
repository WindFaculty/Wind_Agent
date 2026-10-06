def count_pairs(values, target):
    return sum(1 for i in range(len(values)) for j in range(i,len(values)) if values[i]+values[j]==target)
