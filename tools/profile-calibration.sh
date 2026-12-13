#!/bin/bash
# Run from the workspace. Requires Xvfb, the xtest_input release example and Python 3.
# Arguments: scratch directory, absolute release binary, run label, projection model, device count.
set -eu
if [[ $# != 5 ]]; then
    echo "Usage: $0 SCRATCH ABSOLUTE_BINARY LABEL Physical|Cone|Directional DEVICES" >&2
    exit 2
fi
d=$1
binary=$2
tag=$3
mode=$4
count=$5
xvfb="${XVFB:-Xvfb}"
: >"$d/display-$tag"
"$xvfb" -displayfd 3 -screen 0 1600x1000x24 -noreset -nolisten tcp 3>"$d/display-$tag" >"$d/x-$tag" 2>&1 & xp=$!
trap 'kill "$xp" 2>/dev/null || true' EXIT
for i in {1..30}; do test -s "$d/display-$tag" && break; sleep .1; done
export DISPLAY=":$(cat "$d/display-$tag")" LIBGL_ALWAYS_SOFTWARE=1
root="$d/run-$tag"
mkdir -p "$root/screenglow-rs"
python3 - "$root/screenglow-rs/config.json" "$mode" "$count" <<'PY'
import json,sys
out,mode,count=sys.argv[1:]
lights=[dict(id=f"lamp{i}",name=f"Lamp {i}",x=2.7 + (i%10)*.22,y=2 + (i//10)*.25,z=1.2,zone_count=18,device=dict(transport="sim",value=f"lamp{i}")) for i in range(int(count))]
json.dump(dict(active="screen", room=dict(width=6,height=4,screens=[dict(output="screen",x=2.7,y=.72,width=1.4)],lights=lights),projection=mode,room_preview=True,brightness=.5,audio_effects=False,lamp_confirmations=False,smoothing=0),open(out,'w'))
PY
"$binary" --no-bluetooth --metrics --config-root "$root" --seconds 65 >"$d/gui-$tag.log" 2>&1 & app=$!
trap 'kill -TERM "$app" "$xp" 2>/dev/null || true' EXIT
sleep 1.8
click() { target/release/examples/xtest_input click "$@"; }
measure() {
python3 - "$app" "$1" <<'PY'
import os,time,sys,pathlib,collections
pid, label=sys.argv[1:]
root=pathlib.Path('/proc')/pid
def snap():
  def stat(p):
    t=p.read_text().split(') ')[1].split()
    return int(t[11])+int(t[12])
  threads={}
  for p in (root/'task').iterdir():
    try: threads[p.name]=((p/'comm').read_text().strip(),stat(p/'stat'))
    except FileNotFoundError: pass
  return stat(root/'stat'),threads
a0,a=snap(); t=time.monotonic(); time.sleep(3); b0,b=snap()
factor=100/(os.sysconf('SC_CLK_TCK')*(time.monotonic()-t))
by=collections.Counter()
for tid,(name,ticks) in b.items():
  if tid in a: by['llvmpipe' if name.startswith('llvmpipe') else name]+=(ticks-a[tid][1])*factor
rss=next(l for l in (root/'status').read_text().splitlines() if l.startswith('VmRSS'))
print(label,round((b0-a0)*factor,2),rss,len(b),[(k,round(v,2)) for k,v in by.most_common(6)],flush=True)
PY
}
measure idle
click 1062 60
click 950 570
sleep 1
measure static
click 950 455
sleep 2
measure moving
click 400 432
sleep 1
measure selected
click 400 64
click 550 64
click 712 64
sleep 2
measure overlays_off
kill -TERM "$app"
wait "$app"
