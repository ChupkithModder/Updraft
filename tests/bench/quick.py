"""Times the instant commands and the page waits, checking what really happened. Uses its own browser profile and windows.
usage: py quick.py WORKDIR"""
import ctypes, ctypes.wintypes as w, json, os, subprocess, sys, time
W = sys.argv[1]; D = os.path.join(os.path.dirname(__file__), "..", "..", "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe")
u = ctypes.windll.user32; u.SetProcessDPIAware(); u.GetForegroundWindow.restype = w.HWND
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
def dive(*a): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8", timeout=40).stdout.strip()
def front():
    b = ctypes.create_unicode_buffer(200); u.GetWindowTextW(w.HWND(u.GetForegroundWindow()), b, 200); return b.value
def edge(*a): subprocess.Popen([EDGE, "--user-data-dir=" + os.path.abspath(W + "/edgeq"), "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", *a], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
def wait(f, s=4):
    t = time.time()
    while time.time() - t < s:
        if f(): return True
        time.sleep(.02)
    return False
good = []
def ok(name, g, x=""): good.append(bool(g)); print("PASS" if g else "FAIL", f"{name:34}", x, flush=True)
def ask(t):
    r = json.loads(dive("ask", t).splitlines()[-1]) or {}; return r
for n, body in {"anim": "<title>Bench anim</title><body style='margin:0'><canvas id=c width=1200 height=800></canvas><script>let x=c.getContext('2d'),i=0;(function f(){i++;x.fillStyle=`hsl(${i*3%360},70%,50%)`;x.fillRect(0,0,1200,800);requestAnimationFrame(f)})()</script>",
                "slow": "<title>Bench slow</title><body><h1>Loading</h1><script>setTimeout(()=>document.body.innerHTML='<div style=\"height:700px;background:#285\">half</div>',250);setTimeout(()=>document.body.innerHTML='<div style=\"height:700px;background:#a42\"><button>Loaded</button></div>',390)</script>"}.items():
    open(f"{W}/{n}.html", "w").write(body)
page = "file:///" + os.path.abspath(W).replace("\\", "/")
dive("status")
edge("--new-window", "--window-size=1200,900", "--window-position=600,250", page + "/slow.html"); wait(lambda: "Bench slow" in front(), 8); time.sleep(.8)
r = ask("Make a new tab."); ok("make a new tab", r.get("turns") == 0 and wait(lambda: "New tab" in front()), f"{r.get('ms')} ms, front {front()[:30]!r}")
r = ask("close this tab"); ok("close this tab", r.get("turns") == 0 and wait(lambda: "Bench slow" in front()), f"{r.get('ms')} ms")
r = ask("open the calculator app"); ok("open calculator", r.get("turns") == 0 and wait(lambda: front() == "Calculator"), f"{r.get('ms')} ms")
dive("do", "focus Bench slow", "none"); r = ask("switch to calculator"); ok("switch to calculator", r.get("turns") == 0 and wait(lambda: front() == "Calculator"), f"{r.get('ms')} ms")
r = ask("close this window"); ok("close this window", r.get("turns") == 0 and wait(lambda: front() != "Calculator"), f"{r.get('ms')} ms")
dive("do", "focus Bench slow", "none"); r = dive("do", "key f5\nwait idle", "list"); ok("still waits for a loading page", "Loaded" in r, r.splitlines()[0])
edge("--app=" + page + "/anim.html", "--window-size=1200,900", "--window-position=600,250"); wait(lambda: "Bench anim" in front(), 6); time.sleep(.5)
t = time.time(); r = dive("do", "focus Bench anim\nwait idle"); t = time.time() - t; ok("does not wait for an animation", t < 1.4, f"{t:.2f} s (was 3.4)")
dive("do", "focus Bench anim\nkey alt+f4", "none"); time.sleep(.4)
if "Bench slow" in dive("do", "focus Bench slow", "list"): dive("do", "key alt+f4", "none")
print(f"{sum(good)}/{len(good)}")
