"""Interrupts a running job in different ways and checks that it is picked up again. Uses your plan a little.
usage: py side.py WORKDIR [case ...]   (serve.py running)"""
import json, os, re, subprocess, sys, threading, time
W = sys.argv[1]; D = os.path.join(os.path.dirname(__file__), "..", "..", "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe")
LOG = os.path.join(os.path.dirname(__file__), "..", "..", "updraft.log")
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
def dive(*a, t=70): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8", timeout=t).stdout.strip()
def state():
    for _ in range(20):
        try: return json.load(open(W + "/state.json", encoding="utf-8"))
        except (OSError, ValueError): time.sleep(.02)
    return {"log": []}
def bench():
    try: os.remove(W + "/state.json")
    except OSError: pass
    dive("do", "clear\nfocus Updraft bench\nkey alt+f4", "none"); time.sleep(.3)
    # A browser that is just closing swallows the request to open a window, so ask again.
    for i in range(150):
        if os.path.exists(W + "/state.json"): break
        if i % 50 == 0: subprocess.Popen([EDGE, "--user-data-dir=" + os.path.abspath(W + "/edge"), "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--app=http://127.0.0.1:8791/", "--window-size=1300,1000", "--window-position=500,200"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(.1)
    time.sleep(.5); dive("do", "focus Updraft bench", "none")
def clicks(): return [x[1] for x in state()["log"] if x[0] == "tiny"]
JOB = "On this page press a1, then a2, then a3, then a4, then a1 again, in five separate scripts, and look at the screen after each one."
box = os.path.abspath(W + "/box"); os.makedirs(box, exist_ok=True)
def after(n):
    """Once n buttons have been pressed."""
    t = time.time()
    while time.time() - t < 14 and len(clicks()) < n: time.sleep(.03)
CASES = {
 # what is said, after how many presses, what has to be true besides the job being finished in order
 "remark": ("how many have you pressed so far?", 2, lambda log: True),
 "side": (f"quickly make a file called side.txt in {box} with notepad, no, just with a command", 2, lambda log: os.path.exists(box + "/side.txt")),
 "window": ("open the calculator for a second and work out 17 times 23", 2, lambda log: "391" in log or "391" in dive("do", "focus Calculator\nread", "none")),
 "instant": ("open calculator", 2, lambda log: re.search(r"ok +open calc", log.split("task finished")[0], re.I)),
 "later": ("when you're done, open calculator", 2, lambda log: "queued" in log and "Calculator" in dive("do", "say Checking", "list")),
 "drop": ("forget that, just open calculator instead and leave the page alone", 2, None),
}
good = 0; names = sys.argv[2:] or list(CASES)
for n in names:
    say, at, check = CASES[n]
    for f in os.listdir(box):
        if f == "side.txt": os.remove(os.path.join(box, f))
    dive("do", "focus Calculator\nkey alt+f4", "none"); bench(); start = os.path.getsize(LOG); t = time.time()
    out = []; th = threading.Thread(target=lambda: out.append(dive("ask", JOB))); th.start(); after(at); cut = time.time()
    subprocess.run([D, "ask", say], capture_output=True, timeout=70); th.join(); time.sleep(.6)
    while json.loads(dive("status"))["busy"]: time.sleep(.1)
    log = open(LOG, "rb").read()[start:].decode("utf-8", "replace"); c = clicks()
    ok = (c == ["a1", "a2", "a3", "a4", "a1"] and check(log)) if check else (len(c) < 5)
    good += bool(ok); print("PASS" if ok else "FAIL", f"{n:8} pressed {c}, {time.time() - cut:.1f} s from the interruption to the end", flush=True)
dive("do", "focus Calculator\nkey alt+f4", "none"); dive("do", "focus Updraft bench\nkey alt+f4", "none"); print(f"{good}/{len(names)}")
