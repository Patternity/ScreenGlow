"""Summarize bounded mailboxes, connection states and counters from the raw app logs."""
import datetime as dt, pathlib, re, sys, collections
root=pathlib.Path(sys.argv[1])
stages=collections.defaultdict(dict)
for line in (root/"stages.txt").read_text().splitlines():
    stamp, text=line.split(" ",1)
    if m:=re.fullmatch(r"(A|B|C|D|E|E-map|F|G|E soak|H-complex) (start|end)",text):
        stages[m[1]][m[2]]=dt.datetime.fromisoformat(stamp)
links=re.compile(r"(ble:[^ ]+|sim:[^ ]+): [^,]+, write [^,]+, wait [^,]+, overwritten (\d+), pending (\d+) \(([^)]+)\)")
print("stage | samples | unique BLE/sim | coalesced BLE/sim | max simultaneous pending BLE/sim | last cache totals (bakes,hits,invalidations,signatures,plans) | link errors")
for name, limits in stages.items():
    if "end" not in limits: continue
    source={"C":"B","E-map":"E","E soak":"E","F":"E","G":"E","H-complex":"E"}.get(name,name)
    path=root/f"{source}-app.log"
    if not path.exists(): continue
    samples=[]
    for line in path.read_text().splitlines():
        if " INFO metrics " not in line: continue
        if not limits["start"] <= dt.datetime.fromisoformat(line.split()[0]) <= limits["end"]:continue
        samples.append(line)
    if not samples: continue
    total=collections.defaultdict(list)
    peak=collections.Counter()
    errors=collections.Counter()
    for line in samples:
        waiting=collections.Counter()
        for addr, overwritten, pending, state in links.findall(line):
            mode=addr.split(":",1)[0]
            total[addr].append(int(overwritten))
            waiting[mode]+=int(pending)
            if state not in ("Connected","Connecting","Disconnected"): errors[state]+=1
        for mode,count in waiting.items(): peak[mode]=max(peak[mode],count)
    counts=[sum(addr.startswith(mode+":") for addr in total) for mode in ("ble","sim")]
    changed=[sum(max(v)-min(v) for addr,v in total.items() if addr.startswith(mode+":")) for mode in ("ble","sim")]
    last=dict(re.findall(r"(\w+)=([0-9.]+)",samples[-1]))
    print(f"{name} | {len(samples)} | {counts} | {changed} | {[peak['ble'],peak['sim']]} | {[last.get(k) for k in ('bakes','bake_hits','bake_invalidations','bake_signatures','plans')]} | {dict(errors)}")
