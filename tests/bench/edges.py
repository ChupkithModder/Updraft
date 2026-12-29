"""Things that must hold whatever Claude writes: reflexes give way at once, labels that fit twice are reported,
and looking back at a mistake never holds up a new request.
usage: py edges.py WORKDIR   (serve.py running, UPDRAFT_LESSONS set to a file for tests)"""
import ctypes, json, os, re, subprocess, sys, threading, time
W = sys.argv[1]; R = os.path.join(os.path.dirname(os.path.abspath(__file__)), "..", ".."); D = os.path.join(R, "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe"); LOG = R + "/updraft.log"
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"; u = ctypes.windll.user32; u.SetProcessDPIAware()
def dive(*a, t=60): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8", timeout=t).stdout.strip()
def page(p, title):
    try: os.remove(W + "/state.json")
    except OSError: pass
    for i in range(150):
        if os.path.exists(W + "/state.json"): break
        if i % 50 == 0: subprocess.Popen([EDGE, "--user-data-dir=" + os.path.abspath(W + "/edge"), "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--app=http://127.0.0.1:8791/game-" + p, "--window-size=1240,800", "--window-position=500,200"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
        time.sleep(.1)
    time.sleep(.5); dive("do", "focus " + title, "none")
res = []
def ok(n, g, x=""): res.append(bool(g)); print("PASS" if g else "FAIL", f"{n:40}", str(x)[:230].replace("\n", " | "), flush=True)
def during(script, act, after=1.0):
    out = []; th = threading.Thread(target=lambda: out.append(dive("do", script, "none"))); th.start(); time.sleep(after); t = time.time(); act(); th.join(); return out[0], time.time() - t
page("follow", "Updraft bench games"); F = "reflex follow #ffd23f in 274,152,550,300 for 12s"
r, s = during(F, lambda: dive("stop")); ok("a reflex stops when told to", s < .6, f"{s:.2f} s, {r}")
def grab():
    for i in range(25): u.mouse_event(1, 12, 6, 0, 0); time.sleep(.008)
r, s = during(F, grab); ok("a reflex gives the mouse back", s < 1, f"{s:.2f} s, {r}")
r = dive("do", "reflex click #123456 in 274,152,550,300 for 1s", "none"); ok("a wrong colour names the right ones", re.search(r"#[0-9a-f]{6} \d+%", r), r)
dive("do", "focus Updraft bench games\nkey alt+f4", "none"); page("play", "Benchmate")
r = dive("do", 'click "Play"', "none"); ok("says when a label fits twice", "fits several" in r, r)
at = os.path.getsize(LOG); dive("ask", 'Run exactly these lines and nothing else: click "Nonsense button". Then tell me in words what happened.')
time.sleep(1.1); t = time.time(); r = json.loads(dive("ask", "What is 6 times 7? Just say it.").splitlines()[-1]); s = time.time() - t
log = open(LOG, "rb").read()[at:].decode("utf-8", "replace"); ok("a new request during a look-back", "looking back" in log and "42" in json.dumps(r) and s < 4, f"{s:.1f} s, {r.get('text')!r}")
dive("do", "focus Benchmate\nkey alt+f4", "none"); print(f"{sum(res)}/{len(res)}")
