def parse_boolean(text):
    return {'true':True,'yes':True,'1':True,'false':False,'no':False,'0':False}.get(text)
