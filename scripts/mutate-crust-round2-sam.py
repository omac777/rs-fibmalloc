# Round 2 crust sweep. Run it from a PROBE TREE whose identity you can state, not from the working tree:
#   mkdir probe && git archive <sha> | tar -x -C probe && cp -a real/target probe/ && cd probe && python3 .../mutate-crust-round2-sam.py
# Round 2 ran at d03f1c8, where src/arena_test.rs had NO resize tests, so its unit column measured the
# committed unit layer BEFORE dromedary landed 20c606f. Round 2d (mutate-crust-round2d-sam.py) repeats all
# 14 seeds on 20c606f; all 14 verdicts were identical (RTM section 7.4.3). Do not read the two files as
# disagreeing: they are the same experiment on two trees, and the tree must be named for either to mean
# anything. See rs-fibmalloc-wrkspc AGENTS section 3b on the plain-copy hazard.
import json,os,re,subprocess
R=os.getcwd(); SRC="fibmalloc-core/src/arena.rs"
CLEAN=open("../rs-fibmalloc/fibmalloc-core/src/arena.rs").read()
def put(txt): open(SRC,"w").write(txt)
def mut(line,old,new):
    L=CLEAN.split("\n"); t=line-1
    assert old in L[t], f"seed miss {line}: {L[t]!r}"
    L[t]=L[t].replace(old,new); return "\n".join(L)
def run(args):
    p=subprocess.run(["cargo","test","--release","--quiet"]+args,cwd=R,capture_output=True,text=True)
    o=p.stdout+p.stderr
    segv="SIGSEGV" in o or "signal: 11" in o
    names=sorted(set(re.findall(r"^\s*([\w:]+)\s*(?:\.\.\.|---)\s*FAILED",o,re.M)))
    if not names:
        for b in re.findall(r"^failures:\n\n((?:\s+\S+\n)+)",o,re.M): names=sorted(set(names+[x.strip() for x in b.split()]))
    sites=sorted(set(f"{f.split('/')[-1]}:{l}" for f,l in re.findall(r"panicked at ([^:]+):(\d+):",o)))
    if re.search(r"^error\[E\d+",o,re.M) and not names and not segv: return ("INVALID",[],sites)
    if p.returncode==0 and not names: return ("SURVIVED",[],sites)
    v="KILLED-"+("CRASH" if segv else "ASSERT")+("+LIBPANIC" if any(".rs:" in s and "test" not in s.lower() for s in sites) else "")
    return (v,names,sites)
ROWS=[
 ("alloc-zero-arm",6562,"if n == 0 {","if false {"),
 ("alloc-guard-order",6566,"n > (usize::MAX >> 1)","n >= (usize::MAX >> 1)"),
 ("boundary-lt",6588,"if n < FIB_UNIT {","if n <= FIB_UNIT {"),
 ("boundary-le",6593,"} else if n <= crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {","} else if n < crate::config::FIB_DIRECT_LIMIT - crate::config::FIB_DIAGNOSTIC {"),
 ("resize-keep",7194,"let bytes = keep.min(old).min(n);","let bytes = keep.min(n);"),
 ("resize-inplace-arm",7172,"if n <= old {","if n < old {"),
 ("resize-size-overreport",6127,"unsafe { Self::extent(region, p) }","unsafe { Self::extent(region, p) * 2 }"),
 ("release-accepts-foreign",5196,"if region.owner != self.owner_token() {","if false {"),
 ("pop-null-polarity",6965,"return true;","return false;"),
 ("tspop-null-polarity",7014,"return false;","return true;"),
 ("gap-release-spare-noop",6638,"self.state.drop_spare();","// mutated"),
 ("gap-class-index-shift",6213,"self.tier_bytes[i].load(Ordering::Acquire)","self.tier_bytes[(i + 1) % 5].load(Ordering::Acquire)"),
 ("gap-is-valid-const",6157,"self.present(p)","true"),
 ("CONTROL-inert",6108,"pub fn size_of_alloc(&self, p: *const u8) -> usize {","pub fn size_of_alloc(&self, p: *const u8) -> usize { let _ = (p as usize) >> 0;"),
]
out=[]
for name,line,old,new in ROWS:
    put(mut(line,old,new))
    s,sn,ss=run(["--test","uc01_sizes_test","--test","uc02_realloc_test","--test","uc_slice_test","--","--test-threads=1"])
    u,un,us=run(["--lib","--","--test-threads=1"])
    put(CLEAN)
    rec=dict(mutant=name,site=line,scenario=s,scen_killers=sn[:3],scen_panic=ss[:2],unit=u,unit_killers=un[:3],unit_panic=us[:2])
    out.append(rec); print(json.dumps(rec),flush=True)
put(CLEAN)
json.dump(out,open("round2-sam.json","w"),indent=1)
print("FINAL clean md5 ok:",open(SRC).read()==CLEAN)
