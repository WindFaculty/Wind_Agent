def word_frequency(text):
    out={}
    for word in text.split():
        out[word]=out.get(word,0)+1
    return out
