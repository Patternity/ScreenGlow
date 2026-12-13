"""Summarize process samples and matching two-second application metrics."""
import csv, datetime as dt, pathlib, re, statistics as stats, sys

root=pathlib.Path(sys.argv[1])
stages={}
for line in (root/"stages.txt").read_text().splitlines():
    stamp, text=line.split(" ",1)
    match=re.fullmatch(r"(A|B|C|D|E|E-map|F|G|E soak|H-complex) (start|end)",text)
    if match:
        stages.setdefault(match[1],{})[match[2]]=dt.datetime.fromisoformat(stamp)
def values(path):
    with path.open() as stream: return [{k:float(v) for k,v in row.items()} for row in csv.DictReader(stream)]
def median(data,key):
    return stats.median([row[key] for row in data]) if data else None
def fmt(x, decimals=2):
    return "—" if x is None else f"{x:.{decimals}f}"
selected=["background-video","A","B","C","D","E","E-map","F","G","E-soak","H-two-native","H-complex"]
print("| Stage | Time s | App CPU % | Engine % | UI % | System CPU % | Player CPU % | GPU % | Decode % | VRAM MiB | RSS median / peak MiB |")
print("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
for name in selected:
    p=root/f"{name}.csv"
    if not p.exists(): continue
    rows=values(p)
    if not rows: continue
    vals=[fmt(median(rows,key)) for key in ["app_cpu_one_core_pct","engine_cpu_one_core_pct","gui_cpu_one_core_pct","system_cpu_pct","player_cpu_one_core_pct","gpu_pct","decoder_pct","gpu_mib"]]
    print(f"| {name} | {rows[-1]['elapsed_s']:.1f} | "+" | ".join(vals)+f" | {median(rows,'app_rss_mib'):.1f} / {max(r['app_peak_mib'] for r in rows):.1f} |")
print()
print("| Stage | Capture / composition / UI FPS | Capture / sampling ms | Spatial / compose ms | Bakes / invalidations delta | BLE / sim Hz | BLE write / mailbox ms | BLE max waiting | Sim max waiting |")
print("| --- | ---: | ---: | ---: | ---: | ---: | ---: | ---: | ---: |")
number=r"(\d+(?:\.\d+)?)"
link=re.compile(r"(ble:[^ ]+|sim:[^ ]+): "+number+r" Hz, write "+number+r" ms, wait "+number+r" ms, overwritten (\d+), pending (\d+) \(([^)]+)\)")
for name in selected[1:]:
    source={"C":"B","E-map":"E","F":"E","G":"E","E-soak":"E","H-complex":"E"}.get(name,name)
    path=root/(f"{source}-app.log" if not source.startswith("H-") else f"{source}.log")
    if not path.exists(): continue
    window=stages.get(name.replace("E-soak","E soak"),{})
    samples=[]; ui=[]; ble=[]; sim=[]; totals=[]
    for line in path.read_text().splitlines():
        if " INFO " not in line and "  INFO " not in line: continue
        try: stamp=dt.datetime.fromisoformat(line.split()[0])
        except ValueError: continue
        if not source.startswith("H-") and ("start" not in window or "end" not in window or not window["start"] <= stamp <= window["end"]): continue
        if " INFO metrics " in line:
            row=dict((k,float(v)) for k,v in re.findall(r"(\w+)=([0-9.]+)",line))
            samples.append(row)
            resolved=[m.groups() for m in link.finditer(line)]
            ble.extend(item for item in resolved if item[0].startswith("ble:"))
            sim.extend(item for item in resolved if item[0].startswith("sim:"))
            totals.append(len(resolved))
        elif "ui_fps=" in line:
            ui.append(float(line.rsplit("ui_fps=",1)[1]))
    if not samples: continue
    if source.startswith("H-"):
        count=len(values(root/f"{name}.csv"))
        samples=samples[-count:]
        ui=ui[-count:]
    m=lambda key: median(samples,key)
    l=lambda source,i:stats.median(float(item[i]) for item in source) if source else None
    peak=lambda source,i:max(int(item[i]) for item in source) if source else None
    delta=lambda key:samples[-1][key]-samples[0][key]
    print(f"| {name} | {fmt(m('capture_fps'),1)} / {fmt(m('composition_fps'),1)} / {fmt(stats.median(ui) if ui else (0 if name=='G' else None),1)} | {fmt(m('capture_ms'),3)} / {fmt(m('sampling_ms'),3)} | {fmt(m('spatial_ms'),3)} / {fmt(m('compose_ms'),3)} | {delta('bakes'):.0f} / {delta('bake_invalidations'):.0f} | {fmt(l(ble,1),1)} / {fmt(l(sim,1),1)} | {fmt(l(ble,2))} / {fmt(l(ble,3))} | {fmt(peak(ble,5),0)} | {fmt(peak(sim,5),0)} |")
