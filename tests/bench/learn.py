"""Does a mistake teach it something, and does it get the same thing right the next time? Uses your plan a little.
usage: py learn.py WORKDIR   (serve.py running, Updraft started with UPDRAFT_LESSONS set to a file for tests)"""
import json, os, re, subprocess, sys, threading, time
W = sys.argv[1]; L = os.environ["UPDRAFT_LESSONS"]; D = os.path.join(os.path.dirname(__file__), "..", "..", "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe")
LOG = os.path.join(os.path.dirname(__file__), "..", "..", "updraft.log")
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
def dive(*a, t=70): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8", timeout=t).stdout.strip()
def state(): return json.load(open(W + "/state.json", encoding="utf-8"))
def page():
    dive("do", "focus Benchmate\nkey alt+f4", "none"); time.sleep(.4)
    try: os.remove(W + "/state.json")
    except OSError: pass
    for i in range(150):
        if os.path.exists(W + "/state.json"): break
        if i % 50 == 0: subprocess.Popen([EDGE, "--user-data-dir=" + os.path.abspath(W + "/edge"), "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--new-window", "http://127.0.0.1:8791/game-play", "--window-size=1240,800", "--window-position=500,200"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(.1)
    time.sleep(.7); dive("do", "focus Benchmate", "none")
def lessons():
    try: return [l for l in open(L, encoding="utf-8").read().splitlines() if l.startswith("- ")]
    except OSError: return []
def go(name, ask, then=None):
    page(); at = os.path.getsize(LOG); t = time.time(); r = json.loads(dive("ask", ask).splitlines()[-1]); wall = time.time() - t
    if then: dive("ask", then)
    end = time.time() + 9
    while time.time() < end:
        log = open(LOG, "rb").read()[at:].decode("utf-8", "replace")
        if "looked back" in log or ("looking back" not in log and time.time() > end - 7): break
        time.sleep(.2)
    s = state()["log"]; left = len(re.findall(r'click "Play"', log)); print(f"{name}: page says {s}, {wall:.1f} s, turns {r.get('turns')}, plain Play clicks {left}, lessons {len(lessons())}", flush=True); return s, log
if os.path.exists(L): os.remove(L)
ASK = 'click "Play" to start the game against the bot'
# The first click is made for it, the way it went wrong in real use.
s1, _ = go("first time ", ASK)
s1, _ = go("corrected  ", "Start the game against the bot. Use the line: click \"Play\"", "No, not the Play on the left, that one always leaves the page. The green one on the right.")
for l in lessons(): print("   ", l[:300])
dive("restart"); time.sleep(2.5)
s2, log = go("next time  ", "start a game against the bot")
acts = [l.split("ok  ")[-1].strip() for l in log.splitlines() if " ok " in l and "click" in l]
print("PASS" if lessons() and s2[-1] == "started" and len(acts) == 1 else "FAIL", "after a fresh start it clicked:", acts)
dive("do", "focus Benchmate\nkey alt+f4", "none")
