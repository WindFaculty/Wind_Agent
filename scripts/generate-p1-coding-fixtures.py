"""Author the deterministic repair corpus; expected cases are explicit, not derived from reference code."""
import hashlib
import json
from pathlib import Path
from collections import Counter
import sys

ROOT = Path(__file__).resolve().parent.parent
DATA = []
def task(name, args, description, seed, reference, cases):
    DATA.append(dict(domain=name, task_id="CR01-"+name.upper().replace("_", "-"),
        function_name=name, prompt="Repair "+name+" in solution.py using read/write tools. "+description,
        seed_source="def "+name+"("+args+"):\n"+seed+"\n",
        reference_source="def "+name+"("+args+"):\n"+reference+"\n",
        cases=[dict(args=inputs, expected=expected) for inputs, expected in cases]))

task("clamp", "value, low, high", "Return the value clamped to the valid inclusive bounds.",
    "    return min(value, high)", "    return max(low, min(value, high))",
    [([-3,0,5],0),([8,0,5],5),([0,0,5],0),([5,0,5],5),([2,0,5],2),([-9,-5,-1],-5)])
task("ceiling_divide", "n, d", "For positive divisor d, return the mathematical ceiling of n divided by d.",
    "    return n//d", "    return -(-n//d)",
    [([0,3],0),([1,3],1),([6,3],2),([7,3],3),([-1,3],0),([-7,3],-2)])
task("inclusive_sum", "low, high", "Sum every integer from low through high inclusive; reversed bounds yield zero.",
    "    return sum(range(low, high))", "    return sum(range(low, high+1))",
    [([1,3],6),([0,0],0),([3,3],3),([-2,2],0),([5,2],0),([-3,-1],-6)])
task("median", "values", "Return the sorted middle value, averaging two middles for even length; empty input yields None.",
    "    if not values:\n        return None\n    data=sorted(values)\n    return data[len(data)//2]",
    "    if not values:\n        return None\n    data=sorted(values)\n    n=len(data)\n    return data[n//2] if n%2 else (data[n//2-1]+data[n//2])/2",
    [([[]],None),([[3]],3),([[1,4]],2.5),([[5,1,3]],3),([[-4,-2]],-3.0),([[8,2,4,6]],5.0)])
task("signed_round", "value", "Round to the nearest integer with exact halves away from zero.",
    "    return round(value)", "    return int(value+0.5) if value>=0 else int(value-0.5)",
    [([0.0],0),([0.5],1),([-0.5],-1),([2.5],3),([-2.5],-3),([3.2],3)])
task("interval_overlap", "a, b, c, d", "Return whether valid half-open intervals overlap with positive length.",
    "    return max(a,c)<=min(b,d)", "    return max(a,c)<min(b,d)",
    [([0,2,1,3],True),([0,1,1,2],False),([0,0,0,1],False),([-3,-1,-2,0],True),([0,1,2,3],False),([0,4,1,2],True)])
task("range_merge", "intervals", "Sort and merge closed intervals, including touching endpoints; return list pairs.",
    "    out=[]\n    for a,b in sorted(intervals):\n        if out and a<out[-1][1]:\n            out[-1][1]=max(out[-1][1],b)\n        else:\n            out.append([a,b])\n    return out",
    "    out=[]\n    for a,b in sorted(intervals):\n        if out and a<=out[-1][1]:\n            out[-1][1]=max(out[-1][1],b)\n        else:\n            out.append([a,b])\n    return out",
    [([[]],[]),([[[1,2],[2,3]]],[[1,3]]),([[[5,6],[1,2]]],[[1,2],[5,6]]),([[[1,8],[2,3]]],[[1,8]]),([[[-3,-1],[-1,0]]],[[-3,0]]),([[[0,0]]],[[0,0]])])
task("inclusive_contains", "value, low, high", "Test membership in an inclusive interval; invalid bounds match nothing.",
    "    return low<=value<high", "    return low<=value<=high",
    [([0,0,5],True),([5,0,5],True),([6,0,5],False),([-1,0,5],False),([2,3,1],False),([-3,-3,-3],True)])
task("safe_ratio", "n, d", "Return a floating-point quotient, or None for a zero denominator.",
    "    return n//d if d else None", "    return n/d if d else None",
    [([1,2],0.5),([0,4],0.0),([3,0],None),([-3,2],-1.5),([4,-2],-2.0),([6,3],2.0)])
task("step_counter", "start, step, count", "Return the position after count increments; count is nonnegative and the step may be signed.",
    "    return start+step*(count-1)", "    return start+step*count",
    [([0,1,0],0),([0,1,1],1),([5,2,3],11),([5,-2,3],-1),([-3,0,8],-3),([-1,-1,2],-3)])
task("slug_normalize", "text", "Lowercase alphanumeric words; replace runs of non-alphanumeric characters with one hyphen and trim separators.",
    "    return text.lower().replace(' ','-')",
    "    words=''.join(c.lower() if c.isalnum() else ' ' for c in text).split()\n    return '-'.join(words)",
    [([""],""),(["Hello World"],"hello-world"),(["  A   B  "],"a-b"),(["a/b+c"],"a-b-c"),(["---"],""),(["X2_Y3"],"x2-y3")])
task("initials", "name", "Return uppercased first characters of whitespace-separated words.",
    "    return ''.join(word[0] for word in name.split())", "    return ''.join(word[0].upper() for word in name.split())",
    [([""],""),(["alice brown"],"AB"),(["  bob   c  "],"BC"),(["X"],"X"),(["mary ann lee"],"MAL"),(["  "],"")])
task("word_frequency", "text", "Count words case-insensitively after stripping leading/trailing comma, period, semicolon, colon, exclamation and question punctuation; ignore empty words.",
    "    out={}\n    for word in text.split():\n        out[word]=out.get(word,0)+1\n    return out",
    "    out={}\n    for word in text.split():\n        word=word.strip('.,;:!?').lower()\n        if word:\n            out[word]=out.get(word,0)+1\n    return out",
    [([""],{}),(["Hi hi HI"],{"hi":3}),(["Cat, cat! dog."],{"cat":2,"dog":1}),(["!!! ?"],{}),(["a b a"],{"a":2,"b":1}),([" X; x: "],{"x":2})])
task("strip_suffix", "text, suffix", "Remove exactly one matching suffix; an empty suffix leaves the text unchanged.",
    "    return text.rstrip(suffix)", "    return text[:-len(suffix)] if suffix and text.endswith(suffix) else text",
    [(["abcabc","abc"],"abc"),(["hello.txt",".txt"],"hello"),(["abc","z"],"abc"),(["abc",""],"abc"),(["","x"],""),(["abc","abc"],"")])
task("run_length_encode", "text", "Return [character,count] pairs for consecutive runs, preserving run order.",
    "    return [[c,1] for c in text]",
    "    out=[]\n    for c in text:\n        if out and out[-1][0]==c:\n            out[-1][1]+=1\n        else:\n            out.append([c,1])\n    return out",
    [([""],[]),(["a"],[["a",1]]),(["aaabb"],[["a",3],["b",2]]),(["aba"],[["a",1],["b",1],["a",1]]),(["   "],[[" ",3]]),(["11221"],[["1",2],["2",2],["1",1]])])
task("balanced_parentheses", "text", "Ignore other characters; ensure every closing parenthesis has an earlier opening and all openings close.",
    "    return text.count('(')==text.count(')')",
    "    depth=0\n    for c in text:\n        if c=='(':\n            depth+=1\n        elif c==')':\n            depth-=1\n            if depth<0:\n                return False\n    return depth==0",
    [([""],True),(["()"],True),([")("],False),(["(()"],False),(["a(b)c"],True),(["())("],False)])
task("parse_boolean", "text", "Strip surrounding whitespace and ignore case; recognize true/yes/1 and false/no/0, returning None for unknown text.",
    "    return {'true':True,'yes':True,'1':True,'false':False,'no':False,'0':False}.get(text)",
    "    return {'true':True,'yes':True,'1':True,'false':False,'no':False,'0':False}.get(text.strip().lower())",
    [([" TRUE "],True),(["No"],False),(["yes"],True),(["0"],False),(["maybe"],None),([""],None)])
task("csv_unique", "text", "Split on commas, trim items, drop blanks and preserve the first occurrence of each exact item.",
    "    return text.split(',')",
    "    out=[]\n    for item in text.split(','):\n        item=item.strip()\n        if item and item not in out:\n            out.append(item)\n    return out",
    [([""],[]),(["a,a,b"],["a","b"]),([" a , b , a "],["a","b"]),([",,,"],[]),(["X,x"],["X","x"]),(["z,y,z,x"],["z","y","x"])])
task("snake_case", "text", "Normalize delimiter-separated text to lowercase alphanumeric words joined by one underscore; trim separators.",
    "    return text.lower().replace(' ','_')",
    "    words=''.join(c.lower() if c.isalnum() else ' ' for c in text).split()\n    return '_'.join(words)",
    [([""],""),(["Hello World"],"hello_world"),(["a---b"],"a_b"),([" _ A _ "],"a"),(["x2/y3"],"x2_y3"),(["!!!"],"")])
task("longest_common_prefix", "words", "Return the longest leading string shared by all words; empty input returns the empty string.",
    "    return min(words) if words else ''",
    "    if not words:\n        return ''\n    out=''\n    for i in range(min(len(word) for word in words)):\n        c=words[0][i]\n        if all(word[i]==c for word in words):\n            out+=c\n        else:\n            break\n    return out",
    [([[]],""),([["flower","flow","flight"]],"fl"),([["abc"]],"abc"),([["ab",""]],""),([["dog","cat"]],""),([["same","same"]],"same")])
task("stable_unique", "values", "Return distinct comparable values in first-occurrence order.",
    "    return sorted(set(values))",
    "    out=[]\n    for value in values:\n        if value not in out:\n            out.append(value)\n    return out",
    [([[]],[]),([[3,1,3,2]],[3,1,2]),([[1,1]],[1]),([["z","a","z"]],["z","a"]),([[-1,-2,-1]],[-1,-2]),([[2]],[2])])
task("group_totals", "records", "Each record is [category,number]; return sums per category, including repeated and signed values.",
    "    return {key:value for key,value in records}",
    "    out={}\n    for key,value in records:\n        out[key]=out.get(key,0)+value\n    return out",
    [([[]],{}),([[["a",2],["a",3]]],{"a":5}),([[["a",2],["b",4]]],{"a":2,"b":4}),([[["a",-2],["a",2]]],{"a":0}),([[["x",0]]],{"x":0}),([[["b",1],["a",2],["b",3]]],{"b":4,"a":2})])
task("top_k", "values, k", "Return up to k greatest values in descending order, preserving duplicates; nonpositive k returns an empty list.",
    "    return sorted(values)[:k]", "    return sorted(values,reverse=True)[:max(0,k)]",
    [([[],3],[]),([[1,3,2],2],[3,2]),([[2,2,1],2],[2,2]),([[-3,-1,-2],1],[-1]),([[1,2],0],[]),([[1,2],-1],[])])
task("rotate_list", "values, steps", "Rotate right by signed steps modulo the list length; empty input stays empty.",
    "    if not values:\n        return []\n    n=steps%len(values)\n    return values[n:]+values[:n]",
    "    if not values:\n        return []\n    n=steps%len(values)\n    return values[-n:]+values[:-n] if n else list(values)",
    [([[],2],[]),([[1,2,3],1],[3,1,2]),([[1,2,3],-1],[2,3,1]),([[1,2],4],[1,2]),([[5],7],[5]),([[1,2,3],0],[1,2,3])])
task("flatten_once", "rows", "Flatten exactly one level of a list of lists; preserve nested elements inside those rows.",
    "    return list(rows)", "    return [item for row in rows for item in row]",
    [([[]],[]),([[[1,2],[3]]],[1,2,3]),([[[],[1],[]]],[1]),([[[1,[2]]]],[1,[2]]),([[["a"],["b","c"]]],["a","b","c"]),([[[],[]]],[])])
task("count_pairs", "values, target", "Count index pairs i<j whose values sum to target; duplicates at distinct indices count separately.",
    "    return sum(1 for i in range(len(values)) for j in range(i,len(values)) if values[i]+values[j]==target)",
    "    return sum(1 for i in range(len(values)) for j in range(i+1,len(values)) if values[i]+values[j]==target)",
    [([[],0],0),([[1],2],0),([[1,1],2],1),([[1,2,3],4],1),([[0,0,0],0],3),([[-1,1,2],1],1)])
task("window_average", "values, width", "Return averages for every full consecutive window; invalid or oversized width yields an empty list.",
    "    if width<=0 or width>len(values):\n        return []\n    return [sum(values[i:i+width])/width for i in range(len(values)-width)]",
    "    if width<=0 or width>len(values):\n        return []\n    return [sum(values[i:i+width])/width for i in range(len(values)-width+1)]",
    [([[],1],[]),([[1,3,5],2],[2.0,4.0]),([[4],1],[4.0]),([[1,2],0],[]),([[1,2],3],[]),([[-2,2],2],[0.0])])
task("frequency_mode", "values", "Return the most frequent value, breaking ties by earliest occurrence; empty input yields None.",
    "    return min(values) if values else None",
    "    if not values:\n        return None\n    best=values[0]\n    for value in values:\n        if values.count(value)>values.count(best):\n            best=value\n    return best",
    [([[]],None),([[2,1,2]],2),([[3,1]],3),([["b","a","a"]],"a"),([[-2,-1,-1]],-1),([[7]],7)])
task("nested_lookup", "data, keys", "Follow a list of dictionary keys; missing keys or a non-dictionary intermediate return None; empty keys return the original object.",
    "    return data.get(keys[0]) if keys else data",
    "    current=data\n    for key in keys:\n        if not isinstance(current,dict) or key not in current:\n            return None\n        current=current[key]\n    return current",
    [([{"a":{"b":2}},["a","b"]],2),([{},["x"]],None),([{"a":3},["a","b"]],None),([{"x":2},[]],{"x":2}),([{"a":None},["a"]],None),([{"a":{"b":0}},["a","b"]],0)])
task("transition_state", "state, event", "Use the transition table documented in solution.py; repair the wrong terminal transition; unrecognized events leave state unchanged.",
    "    # idle:start->running; running:pause->paused,finish->done; paused:resume->running,finish->done; done:reset->idle\n    table={'idle':{'start':'running'},'running':{'pause':'paused','finish':'paused'},'paused':{'resume':'running','finish':'done'},'done':{'reset':'idle'}}\n    return table.get(state,{}).get(event,state)",
    "    table={'idle':{'start':'running'},'running':{'pause':'paused','finish':'done'},'paused':{'resume':'running','finish':'done'},'done':{'reset':'idle'}}\n    return table.get(state,{}).get(event,state)",
    [(["idle","start"],"running"),(["running","pause"],"paused"),(["running","finish"],"done"),(["paused","resume"],"running"),(["done","reset"],"idle"),(["idle","unknown"],"idle")])


def digest(data):
    return "sha256:"+hashlib.sha256(data).hexdigest()

def main():
    check = sys.argv[1:] == ["--check"]
    if sys.argv[1:] and not check:
        raise SystemExit("Only --check is supported")
    included=[]
    counts=Counter()
    for item in DATA:
        bucket=int(hashlib.sha256(item['task_id'].encode()).hexdigest()[:8],16)%100
        split="DEVELOPMENT" if bucket<60 else "REGRESSION" if bucket<85 else "HOLDOUT"
        counts[split]+=1
        seed=item['seed_source'].encode('utf-8')
        oracle={"schema_version":1,"task_id":item['task_id'],"oracle_kind":"coding_repair",
            "function_name":item['function_name'],"seed_sha256":hashlib.sha256(seed).hexdigest(),
            "reference_source":item['reference_source'],"cases":item['cases']}
        toml=('schema_version = 1\nkind = "coding-repair"\n'+
            '\n'.join(key+' = '+json.dumps(value,ensure_ascii=False) for key,value in
                (("task_id",item['task_id']),("domain",item['domain']),("split",split),
                 ("title",item['domain'].replace('_',' ')),("prompt",item['prompt'])))+
            '\n\n[fixture]\ncrate = "wind-evaluation"\noracle = "oracle.json"\n').encode('utf-8')
        files={"task.toml":toml,"solution.py":seed,"oracle.json":(json.dumps(oracle,indent=2)+"\n").encode('utf-8')}
        folder=ROOT/'evaluation/tasks-coding'/item['domain']
        for filename,data in files.items():
            path=folder/filename
            if path.exists() and path.read_bytes()!=data:
                raise SystemExit(f"Refusing to overwrite differing pinned fixture: {path}")
            if check:
                if not path.exists():
                    raise SystemExit(f"Missing fixture: {path}")
            else:
                folder.mkdir(parents=True,exist_ok=True)
                path.write_bytes(data)
        included.append({"task_id":item['task_id'],"domain":item['domain'],"split":split,
            "oracle":"oracle.json","task_digest":digest(toml),"oracle_digest":digest(files['oracle.json']),
            "solution_digest":digest(seed)})
    receipt={"answer_contract_version":"coding-repair-v1","dataset_version":"python-function-repair-v1",
        "included_count":len(included),"excluded_count":0,"included":included,"excluded":[],
        "split_counts":dict(counts),"split_rule":"sha256(task_id)[:8] % 100; bands 60/85/100",
        "scope":"30 pure Python function file repairs; production repository/editor parity unmeasured"}
    path=ROOT/'evaluation/bench/tasks-coding.manifest.json'
    data=(json.dumps(receipt,indent=2)+"\n").encode('utf-8')
    if check:
        if not path.is_file() or path.read_bytes()!=data:
            raise SystemExit("Manifest drift")
    else:
        path.write_bytes(data)
    print(json.dumps({"tasks":len(included),"splits":dict(counts),"check":check}))

if __name__ == "__main__":
    main()
