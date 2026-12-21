"""Round 2b (SUPERSEDED by mutate-crust-round2d-sam.py; kept as the record of a falsified prediction).

Reads its inputs from sibling scratch copies (`../headcensus-sam`, `../rs-fibmalloc`) rather than from git, so
it is NOT reproducible once those directories are gone. Round 2d is the reproducible equivalent: same two
seeds, same verdicts, but the tree is `git archive 20c606f`. See RTM §7.4.2 for what this run disproved and
§7.4.3 for the committed-tree confirmation.

Round 2b: does dromedary's (uncommitted) 9.7 resize matrix flip rows 5/6 at unit altitude?"""
import json,os,subprocess,re
R=os.getcwd(); SRC="fibmalloc-core/src/arena.rs"; TST="fibmalloc-core/src/arena_test.rs"
CLEAN=open("../rs-fibmalloc/fibmalloc-core/src/arena.rs").read()
HEAD=open("../headcensus-sam/fibmalloc-core/src/arena_test.rs").read()
TREE=open("../rs-fibmalloc/fibmalloc-core/src/arena_test.rs").read()
print("arena_test HEAD md5-ish len",len(HEAD),"TREE len",len(TREE),"resize_ fns in TREE",len(re.findall(r"^fn resize_",TREE,re.M)))
ROWS=[("resize-keep",7194,"let bytes = keep.min(old).min(n);","let bytes = keep.min(n);"),
      ("resize-inplace-arm",7172,"if n <= old {","if n < old {")]
def run(args):
    p=subprocess.run(["cargo","test","--release","--quiet"]+args,capture_output=True,text=True)
    o=p.stdout+p.stderr
    segv="SIGSEGV" in o or "signal: 11" in o
    names=sorted(set(re.findall(r"^\s*([\w:]+)\s*(?:\.\.\.|---)\s*FAILED",o,re.M)))
    sites=sorted(set(f"{f.split('/')[-1]}:{l}" for f,l in re.findall(r"panicked at ([^:]+):(\d+):",o)))
    if p.returncode==0 and not names and not segv: return ("SURVIVED",names,sites)
    return ("KILLED-"+("CRASH" if segv else "ASSERT"),names,sites)
out=[]
for name,line,old,new in ROWS:
    L=CLEAN.split("\n"); assert old in L[line-1], (name,L[line-1])
    L[line-1]=L[line-1].replace(old,new); open(SRC,"w").write("\n".join(L))
    open(TST,"w").write(TREE)          # dromedary's matrix
    u,un,us=run(["--lib","--","--test-threads=1","resize_"])
    uf,ufn,_=run(["--lib","--","--test-threads=1"])   # whole lib, no filter
    rec=dict(mutant=name,layer="unit",matrix="dromedary-uncommitted",
             filtered=u,filtered_killers=[x.split("::")[-1] for x in un[:4]],panic=us[:2],
             whole_lib=uf,whole_killers=[x.split("::")[-1] for x in ufn[:4]])
    out.append(rec); print(json.dumps(rec),flush=True)
    open(SRC,"w").write(CLEAN); open(TST,"w").write(HEAD)
json.dump(out,open("round2b-sam.json","w"),indent=1)
print("restored arena.rs:",open(SRC).read()==CLEAN,"arena_test:",open(TST).read()==HEAD)
