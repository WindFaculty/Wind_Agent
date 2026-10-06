def nested_lookup(data, keys):
    return data.get(keys[0]) if keys else data
