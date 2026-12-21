#!/usr/bin/env python3
"""Round 2d: the 14 crust seeds re-run against the COMMITTED tree at 20c606f.

Round 2 (../probe-sam) measured the unit layer where fibmalloc-core/src/arena_test.rs had no resize
tests, and round 2b measured dromedary's matrix while it was still uncommitted. Both describe tree
states that no longer exist: dromedary landed the matrix as 20c606f, on top of my d03f1c8. So the
rows that survived in one run and not the other are not comparable. This run's inputs are
reproducible from git alone:

    fibmalloc-core/src/arena.rs       @ 20c606f   (md5 20312f15, the seeded source)
    fibmalloc-core/src/arena_test.rs  @ 20c606f   (11 resize_ tests + is_fibonacci, now committed)
    fibmalloc-core/tests/uc01_sizes_test.rs   @ 8034e00
    fibmalloc-core/tests/uc02_realloc_test.rs @ d03f1c8
    fibmalloc-core/tests/uc_slice_test.rs     untracked, my lane, added to the scenario layer

Everything else - seed lines, replacement text, verdict vocabulary - is byte-identical to
mutate-crust-round2-sam.py, so any difference between round 2 and round 2d is attributable to the
test tree and not to the harness. Run from the root of a tree built by `git archive 20c606f` with
uc_slice_test.rs copied into fibmalloc-core/tests/.
"""
import json,os,re,subprocess,sys
R=os.path.abspath(sys.argv[1] if len(sys.argv)>1 else ".")
SRC=os.path.join(R,"fibmalloc-core/src/arena.rs")
CLEAN=open(SRC).read()
import hashlib; SITE=hashlib.md5(CLEAN.encode()).hexdigest()
def put(t): open(SRC,"w").write(t)
def mut(line,old,new):
    L=CLEAN.split("\n"); t=line-1
    assert old in L[t], f"seed miss {line}: {L[t]!r}"
    L[t]=L[t].replace(old,new); return "\n".join(L)
def run(args,extra=[]):
    p=subprocess.run(["cargo","test","--release","--quiet"]+args+extra,cwd=R,capture_output=True,text=True)
    o=p.stdout+p.stderr
    segv="SIGSEGV" in o or "signal: 11" in o
    names=sorted(set(re.findall(r"^\s*([\w:]+)\s*(?:\.\.\.|---)\s*FAILED",o,re.M)))
    if not names:
        for b in re.findall(r"^failures:\n\n((?:\s+\S+\n)+)",o,re.M):
            names=sorted(set(names+[x.strip() for x in b.split() if x.strip()]))
    sites=sorted(set(f"{f.split('/')[-1]}:{l}" for f,l in re.findall(r"panicked at ([^:]+):(\d+):",o,re.M)))
    if re.search(r"^error\[E\d+",o,re.M) and not names and not segv: return ("INVALID",[],sites)
    if p.returncode==0 and not names and not segv: return ("SURVIVED",[],sites)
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
json.dump(dict(tree="20c606f",arena_md5=SITE,unit_file="src/arena_test.rs @ 20c606f: 11 resize tests committed",
               results=out),open(os.path.join(R,"round2d-sam.json"),"w"),indent=1)
print("FINAL clean md5 ok:",open(SRC).read()==CLEAN,SITE[:8])
