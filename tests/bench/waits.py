"""How long after the effect of a click is complete does the result come back? On a still page and over a moving background.
No model involved.   usage: py waits.py WORKDIR   (serve.py running)"""
import json, os, re, subprocess, sys, time
W = sys.argv[1]; D = os.path.join(os.path.dirname(__file__), "..", "..", "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe")
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
def dive(*a, t=60): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8", timeout=t).stdout.strip()
def state():
    for _ in range(40):
        try: return json.load(open(W + "/state.json", encoding="utf-8"))["log"]
        except (OSError, ValueError, KeyError): time.sleep(.02)
    return []
early = []; late = []; truth = []
for kind in sys.argv[2:] or ("still", "lively"):
    try: os.remove(W + "/state.json")
    except OSError: pass
    dive("do", "focus Updraft bench\nkey alt+f4", "none"); time.sleep(.4)
    subprocess.Popen([EDGE, "--user-data-dir=" + os.path.abspath(W + "/edge"), "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--app=http://127.0.0.1:8791/waits?" + kind, "--window-size=1240,860", "--window-position=500,200"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(100):
        if os.path.exists(W + "/state.json"): break
        time.sleep(.05)
    dive("do", "focus Updraft bench waits\nwait 1200ms", "none")
    for k in ("Now", "Fade", "Slow", "Load", "Tick", "Dead", "Game"):
        for script in (f'click "{k}"', f'click "{k}"\nwait change 5'):
            if k in ("Dead",) and "wait" in script: continue
            if k == "Tick": script = script.replace('"Tick"', '"Tick"')
            n = len(state()); r = dive("do", script, "full"); t = time.time() * 1000; s = state()[n:]
            c = [x["at"] for x in s if x.get("click")]; d = [x["at"] for x in s if x.get("done")]
            if not c: print(f"FAIL  {kind:7}{k:6} never clicked: {r[:120]!r}"); early.append(k); continue
            truth.append([n, kind, k, 'wait' in script, c[0], d[0] if d else None])
            # Not finished yet when the result came back.
            if not d: print(f"EARLY {kind:7}{k:6} {'with wait' if 'wait' in script else 'plain':10} back {t - c[0]:5.0f} ms after the click, before it was done"); early.append(k); time.sleep(2); truth[-1][5] = next((x['at'] for x in state()[n:] if x.get('done')), None)
            else: late.append(t - d[0]); print(f"ok    {kind:7}{k:6} {'with wait' if 'wait' in script else 'plain':10} back {t - c[0]:5.0f} ms after the click, {t - d[0]:5.0f} ms after it was done")
            time.sleep(2.7 if k == "Game" else .5)
dive("do", "focus Updraft bench waits\nkey alt+f4", "none"); late.sort()
print(f"{len(early)} too early; the rest {sum(late) / max(1, len(late)):.0f} ms after it was done on average, {late[len(late) // 2]:.0f} median, {late[-1]:.0f} at worst")

json.dump([{"name": f"{a[1]} {a[2]}{' with wait' if a[3] else ''}", "click": a[4], "done": a[5]} for a in truth], open(W + "/truth.json", "w"))
