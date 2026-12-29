"""Plays small games with the reflex actions and measures how well, and times `wait change`. Silent, own browser profile.
usage: py games.py WORKDIR [aim moving react jump follow turns]   (serve.py running)"""
import json, os, re, subprocess, sys, time
W = sys.argv[1]; D = os.path.join(os.path.dirname(__file__), "..", "..", "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe")
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
def dive(*a, t=80): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8", timeout=t).stdout.strip()
def state():
    for _ in range(40):
        try: return json.load(open(W + "/state.json", encoding="utf-8"))
        except (OSError, ValueError): time.sleep(.02)
    return {"hits": 0, "miss": 0, "log": []}
def page(p):
    import ctypes; find = ctypes.windll.user32.FindWindowW; find.restype = ctypes.c_void_p
    dive("do", "focus Updraft bench\nkey alt+f4", "none"); t = time.time()
    # The old page reports until it is really gone.
    while find(None, "Updraft bench games") and time.time() - t < 3: time.sleep(.05)
    time.sleep(.2)
    try: os.remove(W + "/state.json")
    except OSError: pass
    subprocess.Popen([EDGE, "--user-data-dir=" + os.path.abspath(W + "/edge"), "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--app=http://127.0.0.1:8791/game-" + p, "--window-size=1240,800", "--window-position=500,200"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(80):
        if os.path.exists(W + "/state.json"): break
        time.sleep(.05)
    while not find(None, "Updraft bench games"):
        if time.time() - t > 12: sys.exit("the page did not open")
        time.sleep(.05)
    r = dive("do", "focus Updraft bench games\nwait 300ms", "list")
    # Where the page starts on the screenshot: its status line sits 40 pixels in and its box begins 70 down.
    d = [l for l in r.splitlines() if " doc " in l]
    import ctypes; u = ctypes.windll.user32; u.SetProcessDPIAware(); u.FindWindowW.restype = ctypes.c_void_p
    h = u.FindWindowW(None, "Updraft bench games"); w = (ctypes.c_long * 4)(); u.GetClientRect(ctypes.c_void_p(h), w); p0 = (ctypes.c_long * 2)(); 
    ctypes.windll.user32.MapWindowPoints(ctypes.c_void_p(h), None, p0, 1)
    k = max(1, u.GetSystemMetrics(0) / 1280); dpi = u.GetDpiForWindow(ctypes.c_void_p(h)) / 96
    # The title bar of an app window belongs to the client area, so measure the page from the bottom.
    return k, dpi, p0[0], p0[1], w[2], w[3]
def area(g, x, y, w, h, inner=(1240, 800)):
    k, dpi, l, t, cw, ch = g; bar = float(os.environ.get("BAR", "33")) * dpi
    return [round(v) for v in ((l + x * dpi) / k, (t + bar + y * dpi) / k, w * dpi / k, h * dpi / k)]
res = []
def ok(name, good, x): res.append(bool(good)); print("PASS" if good else "FAIL", f"{name:7}", x, flush=True)
def med(v): return sorted(v)[len(v) // 2] if v else None
for m in sys.argv[2:] or ["aim", "moving", "react", "jump", "follow", "turns"]:
    g = page(m); a = ",".join(map(str, area(g, 40, 70, 1100, 300 if m == "jump" else 600)))
    if m == "aim":
        r = dive("do", f"reflex click #95c3e8 in {a} for 20s x30", "none"); time.sleep(.2); s = state()
        told = int(re.search(r"(\d+) hit", r)[1])
        ok(m, s["hits"] >= 29 and s["miss"] <= 1 and abs(told - s["hits"]) <= 1, f"{s['hits']} hits, {s['miss']} misses, {med(s['log'])} ms per target | {r[:200]}")
    if m == "moving":
        r = dive("do", f"reflex click #ffd23f in {a} for 8s x30", "none"); time.sleep(.2); s = state()
        ok(m, s["hits"] >= 25 and s["miss"] <= s["hits"] / 5, f"{s['hits']} hits, {s['miss']} misses | {r[:200]}")
    if m == "react":
        x = area(g, 500, 300, 1, 1); r = dive("do", f"reflex click {x[0]},{x[1]} when #0000ff in {a} for 2.5s", "none")
        # Screens shift colours, so take the green from what the failed try says is there.
        green = [c for c in re.findall(r"#([0-9a-f]{6}) ", r.split("Colours")[-1]) if int(c[2:4], 16) > int(c[:2], 16) + 40][0]
        r = dive("do", f"reflex click {x[0]},{x[1]} when #{green} in {a} for 15s x5", "none"); time.sleep(.2); s = state()
        ok(m, s["hits"] == 5 and s["miss"] == 0, f"{s['log']} ms, {s['miss']} too early | {r[:160]}")
    if m == "jump":
        b = area(g, 160, 270, 980, 46); x = area(g, 240, 0, 1, 1)[0]
        r = dive("do", f"reflex key space when #535353 reaches {x} in {','.join(map(str, b))} for 27s", "none"); time.sleep(.2); s = state()
        ok(m, s["miss"] <= 1 and s["hits"] > 15, f"{s['hits']} cleared, {s['miss']} crashed at {s['log']} s, {s.get('jumps')} jumps | {r[:160]}")
    if m == "follow":
        r = dive("do", f"reflex follow #ffd23f in {a} for 6s", "none"); s = state(); v = s["log"][-10:-1]
        ok(m, v and med(v) >= 90, f"on the ball {med(v)}% of the time | {r[:160]}")
    if m == "turns":
        x = area(g, 40 + 105, 70 + 105, 1, 1); b = ",".join(map(str, area(g, 40, 70, 560, 560))); r = dive("do", f"click {x[0]},{x[1]}\nwait turn 8 in {b}", "none"); t = time.time() * 1000; s = state()
        ok(m, s.get("answer") and 0 < t - s["answer"] < 900, f"back {t - s.get('answer', 0):.0f} ms after the answer came | {r[:160]}")
        time.sleep(1); x = area(g, 40 + 245, 70 + 105, 1, 1); r = dive("do", f"click {x[0]},{x[1]}\nwait change 8", "none"); t = time.time() * 1000; s = state()
        ok("change", 0 < t - s["at"] < 700, f"back {t - s['at']:.0f} ms after its own click showed | {r[:160]}")
dive("do", "focus Updraft bench games\nkey alt+f4", "none")
print(f"{sum(res)}/{len(res)}")
