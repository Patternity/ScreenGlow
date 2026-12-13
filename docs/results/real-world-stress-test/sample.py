"""Sample machine, ScreenGlow and common player processes without capturing media."""
import csv, pathlib, subprocess, sys, time, os

pid, seconds, output = int(sys.argv[1]), int(sys.argv[2]), sys.argv[3]
root=pathlib.Path("/proc")
application=root/str(pid)
clock=os.sysconf("SC_CLK_TCK")
players={"chrome","chromium","firefox","Web Content","Isolated Web Co","RDD Process","mpv","vlc","ffplay","brave","msedge"}

def stat(path):
    raw=path.read_text()
    fields=raw.rsplit(") ",1)[1].split()
    return int(fields[11])+int(fields[12]), int(fields[21])*os.sysconf("SC_PAGE_SIZE")/2**20

def procs():
    totals={}
    for path in root.iterdir():
        if not path.name.isdigit(): continue
        try:
            if (path/"comm").read_text().strip() in players:
                totals[path.name]=stat(path/"stat")
        except (FileNotFoundError,PermissionError,ProcessLookupError,IndexError):
            pass
    return totals

def tasks():
    data={}
    for path in (application/"task").iterdir():
        try:
            data[path.name]=((path/"comm").read_text().strip(),stat(path/"stat")[0])
        except (FileNotFoundError,ProcessLookupError):
            pass
    return data

def sample():
    values=list(map(int,(root/"stat").read_text().splitlines()[0].split()[1:9]))
    app=stat(application/"stat") if pid else (0,0)
    task=tasks() if pid else {}
    player=procs()
    peak=0
    if pid:
        peak=next(float(line.split()[1])/1024 for line in (application/"status").read_text().splitlines() if line.startswith("VmHWM:"))
    return time.monotonic(),sum(values),values[3]+values[4],app,task,player,peak

def gpu():
    result=subprocess.check_output(["nvidia-smi","--query-gpu=utilization.gpu,utilization.decoder,memory.used","--format=csv,noheader,nounits"],text=True,timeout=3)
    return [int(value.strip()) for value in result.splitlines()[0].split(",")]

with open(output,"w",newline="",buffering=1) as stream:
    writer=csv.writer(stream)
    writer.writerow(["elapsed_s","system_cpu_pct","app_cpu_one_core_pct","engine_cpu_one_core_pct","gui_cpu_one_core_pct","player_cpu_one_core_pct","app_rss_mib","app_peak_mib","player_aggregate_rss_mib","threads","gpu_pct","decoder_pct","gpu_mib"])
    previous=sample()
    started=previous[0]
    while time.monotonic()-started < seconds:
        time.sleep(2)
        current=sample()
        stamp,total,idle,app,threads,player,peak=current
        old_stamp,old_total,old_idle,old_app,old_threads,old_player,_=previous
        factor=100/((stamp-old_stamp)*clock)
        thread=lambda name: sum(t-old_threads.get(tid,(n,t))[1] for tid,(n,t) in threads.items() if name(tid,n))*factor
        media=sum(t-old_player.get(key,(t,0))[0] for key,(t,_) in player.items())*factor
        combined_rss=sum(rss for _,rss in player.values())
        writer.writerow([round(stamp-started,2),round(100*(1-(idle-old_idle)/(total-old_total)),2),round((app[0]-old_app[0])*factor,2),round(thread(lambda _,n:n.startswith("screenglow-engi")),2),round(thread(lambda tid,_:tid==str(pid)),2),round(media,2),round(app[1],1),round(peak,1),round(combined_rss,1),len(threads),*gpu()])
        previous=current
