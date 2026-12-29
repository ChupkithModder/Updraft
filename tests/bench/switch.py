"""Claude must never click or type into a window the person switched to. Plays the person with a small window of its own.
usage: py switch.py WORKDIR   (serve.py running)"""
import ctypes, json, os, subprocess, sys, threading, time, tkinter as tk
W = sys.argv[1]; D = os.path.join(os.path.dirname(__file__), "..", "..", "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe")
u = ctypes.windll.user32; u.SetProcessDPIAware()
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
def dive(*a): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8", timeout=60).stdout.strip()
def state(): return json.load(open(W + "/state.json", encoding="utf-8"))
root = tk.Tk(); root.title("Person's notes"); root.geometry("420x160+1900+900"); box = tk.Text(root, font=("Segoe UI", 12)); box.pack(); root.update()
def click(x, y):
    u.SetCursorPos(x, y); time.sleep(.03); u.mouse_event(2, 0, 0, 0, 0); time.sleep(.07); u.mouse_event(4, 0, 0, 0, 0)
results = []
def ok(name, good, extra=""): results.append(good); print("PASS" if good else "FAIL", name, extra, flush=True)
def run():
    dive("do", "focus Updraft bench\nkey alt+f4", "none"); time.sleep(.4)
    try: os.remove(W + "/state.json")
    except OSError: pass
    subprocess.Popen([EDGE, "--user-data-dir=" + os.path.abspath(W + "/edge"), "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--app=http://127.0.0.1:8791/", "--window-size=1300,1000", "--window-position=500,200"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    time.sleep(2.2)
    def during(script, act, after=.9):
        out = []; t = threading.Thread(target=lambda: out.append(dive("do", script, "none"))); t0 = time.time(); t.start(); time.sleep(after); act(); t.join(); return out[0], time.time() - t0
    r, s = during('focus Updraft bench\nclick "Name"\nwait 1500ms\ntype Grace', lambda: click(2050, 1000))
    time.sleep(.4); ok("typing after the person switched", state()["name"] == "Grace" and box.get("1.0", "end").strip() == "", f"{s:.1f}s page={state()['name']!r} person={box.get('1.0', 'end').strip()!r}")
    r, s = during('focus Updraft bench\nwait 1500ms\nclick "a2"\nkey tab', lambda: click(2050, 1000))
    time.sleep(.3); ok("clicking after the person switched", state()["log"][-1][1] == "a2", f"{s:.1f}s")
    def wiggle():
        for i in range(40): u.SetCursorPos(1500 + i * 5, 900); time.sleep(.01)
    r, s = during('focus Updraft bench\nwait 1500ms\nclick "a4"', wiggle)
    time.sleep(.3); ok("mouse movement alone changes nothing", state()["log"][-1][1] == "a4" and s < 3.2, f"{s:.1f}s")
    cover = []; root.after(0, lambda: (root.attributes("-topmost", True), root.geometry("1300x960+500+200"), root.update(), cover.append((root.winfo_rootx(), root.winfo_width(), root.attributes("-topmost")))))
    t = time.time()
    while not cover and time.time() - t < 3: time.sleep(.05)
    time.sleep(.3); n = len(state()["log"])
    r = dive("do", 'focus Updraft bench\nclick "a1"', "none"); time.sleep(.3)
    ok("refuses to click through a window on top", "covers that spot" in r and len(state()["log"]) == n, f"{cover} {r[:120]!r}")
    root.after(0, lambda: (root.attributes("-topmost", False), root.lift())); time.sleep(.4)
    r = dive("do", 'focus Updraft bench\nclick "a1"', "none"); time.sleep(.3)
    ok("brings its own window above an ordinary one", state()["log"][-1][1] == "a1")
    print(f"{sum(results)}/{len(results)}"); root.after(0, root.destroy)
threading.Thread(target=run, daemon=True).start(); root.after(58000, root.destroy); root.mainloop()
