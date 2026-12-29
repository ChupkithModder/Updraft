"""Is the picture Claude gets the screen as it is now? Compares it with an independent grab.
usage: py fresh.py WORKDIR   (serve.py running)"""
import os, subprocess, sys, time, numpy as np
from PIL import Image, ImageGrab
import ctypes
ctypes.windll.user32.SetProcessDPIAware()
W = sys.argv[1]; D = os.path.join(os.path.dirname(__file__), "..", "..", "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe")
EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
def dive(*a): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8").stdout.strip()
def small(i): return np.asarray(i.convert("L").resize((320, 180), Image.BOX)).astype(int)
bad = 0
def check(what):
    global bad
    dive("look", W + "/fresh.jpg"); a = small(Image.open(W + "/fresh.jpg")); b = small(ImageGrab.grab())
    off = (np.abs(a - b) > 24).mean(); ok = off < 0.02; bad += not ok
    print(f"{'ok   ' if ok else 'STALE'} {what:34} {off:6.1%} of the picture differs", flush=True)
def edge(p, x): subprocess.Popen([EDGE, "--user-data-dir=" + os.path.abspath(W + "/edge"), "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--app=http://127.0.0.1:8791/" + p, "--window-size=1300,1000", f"--window-position={x},200"], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
check("first look")
edge("", 500); time.sleep(2.2); check("window opened")
dive("do", "focus Updraft bench\nwindow left", "none"); time.sleep(.5); check("window moved")
dive("do", "focus Updraft bench\nfill \"Name\": Grace", "none"); check("typed")
dive("quit"); time.sleep(.6); dive("status"); time.sleep(.5); check("after a restart")
dive("do", "focus Updraft bench\nwindow close", "none"); time.sleep(.7); check("window closed")
time.sleep(13); edge("chart", 900); time.sleep(2.2); check("after going idle")
dive("do", "focus Updraft bench\nkey alt+f4", "none"); time.sleep(.7); check("closed again")
print("stale pictures:", bad)
