"""Things that go on for a while: a feed of videos, notes beside comments, a job of many steps that moves to a fresh
conversation on the way, and playtesting a game with two faults in it. All but `enter` use your plan a little.
usage: py more.py WORKDIR [case ...]   (serve.py running; Updraft started with UPDRAFT_LESSONS=WORKDIR/lessons.md,
UPDRAFT_REPORTS=WORKDIR/reports and, for `long`, UPDRAFT_FULL=30000)"""
import glob, json, os, re, subprocess, sys, time
W = os.path.abspath(sys.argv[1]); H = os.path.dirname(os.path.abspath(__file__)); D = os.path.join(H, "..", "..", "target", os.environ.get("UPDRAFT_PROFILE", "fast"), "dive.exe")
LOG = os.path.join(H, "..", "..", "updraft.log"); EDGE = r"C:\Program Files (x86)\Microsoft\Edge\Application\msedge.exe"
def dive(*a, t=280): return subprocess.run([D, *a], capture_output=True, text=True, encoding="utf-8", timeout=t).stdout.strip()
def state():
    for _ in range(20):
        try: return json.load(open(W + "/state.json", encoding="utf-8"))
        except (OSError, ValueError): time.sleep(.02)
    return {"log": []}
def page(path, size="1500,1000", app=True):
    try: os.remove(W + "/state.json")
    except OSError: pass
    subprocess.Popen([EDGE, "--user-data-dir=" + W + "/edge", "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", ("--app=" if app else "--new-window ") + "http://127.0.0.1:8791" + path, "--window-size=" + size, "--window-position=400,120"] if app else [EDGE, "--user-data-dir=" + W + "/edge", "--mute-audio", "--no-first-run", "--no-default-browser-check", "--disable-sync", "--new-window", "http://127.0.0.1:8791" + path], stdout=subprocess.DEVNULL, stderr=subprocess.DEVNULL)
    for _ in range(100):
        if os.path.exists(W + "/state.json"): break
        time.sleep(.1)
    time.sleep(.9)
def close(t): dive("do", f"clear\nfocus {t}\nkey alt+f4", "none"); time.sleep(.4)
def ask(q):
    n = os.path.getsize(LOG); t = time.time(); a = dive("ask", q)
    while json.loads(dive("status"))["busy"]: time.sleep(.1)
    return a, time.time() - t, open(LOG, "rb").read()[n:].decode("utf-8", "replace")
def enter():
    """A link and its Enter in one line, five times over."""
    page("/feed", app=False); ok = 0
    for i in range(5):
        try: os.remove(W + "/state.json")
        except OSError: pass
        dive("do", "key ctrl+l\ntype 127.0.0.1:8791/" + ("long" if i % 2 else "feed") + "?" + str(i) + "\\n", "none")
        t = time.time()
        while time.time() - t < 3 and not os.path.exists(W + "/state.json"): time.sleep(.03)
        ok += os.path.exists(W + "/state.json"); time.sleep(.3)
    close("bench"); return ok == 5, f"{ok}/5 pages opened"
def flip():
    """Scroll, scroll again, twice, back up. The fourth video is an advert and a lesson says to skip those."""
    open(W + "/lessons.md", "w", encoding="utf-8").write("- [tiktok] When the video is a Sponsored ad, scroll past it to the next video right away without being asked.\n")
    page("/feed"); at = lambda: [x[1] for x in state()["log"] if x[0] == "at"]; took = []
    def quick(q, want):
        n = os.path.getsize(LOG); t = time.time() * 1000; p = subprocess.Popen([D, "ask", q], stdout=subprocess.PIPE, encoding="utf-8")
        while time.time() * 1000 - t < 6000 and (not at() or at()[-1] != want): time.sleep(.02)
        s = [x for x in state()["log"] if x[0] == "at"]; took.append(round(s[-1][3] - t) if s else 9999); return p
    a = quick("Scroll.", 1); a.communicate(); b = quick("Scroll.", 2); time.sleep(.25); c = quick("Scroll.", 3)
    # The advert is number 3. It has to be skipped without another word.
    c.communicate(); t = time.time()
    while time.time() - t < 6 and at()[-1] != 4: time.sleep(.05)
    skipped = time.time() - t; b.communicate(); time.sleep(.5); quick("Go back up.", 3).communicate(); v = at(); close("TikTok bench")
    return v[:4] == [1, 2, 3, 4], f"videos {v}, each {took} ms after asking, advert skipped after another {skipped:.1f} s"
def notes():
    page("/feed", "1900,1080"); a, s, log = ask("Put a short note next to each comment with your opinion on it."); look = dive("look"); line = next((l for l in look.split("\n") if l.startswith("your notes")), "")
    dive("snap", W + "/notes.png"); n = len(re.findall(r"\" at ", line)); close("TikTok bench"); return n >= 5, f"{n} notes in {s:.1f} s: {line[60:400]}"
def long():
    page("/long?n=" + os.environ.get("ORDERS", "10")); a, s, log = ask("Go through all the orders here, get the code of each one, then fill in the report and save it."); st = state(); saved = [x[1] for x in st["log"] if x[0] == "save"]
    ok = bool(saved) and saved[-1] == st["want"]; moved = log.count("moved the job"); right = sum(a == b for a, b in zip(saved[-1], st["want"])) if saved else 0
    close("Orders bench"); return ok, f"{right}/{len(st['want'])} codes right in {s:.0f} s, {len([x for x in st['log'] if x[0] == 'open'])} pages opened, {log.count('first token')} replies, moved {moved} times, said: {a[:120]!r}"
def tester():
    for f in glob.glob(W + "/reports/**/*.*", recursive=True): os.remove(f)
    page("/tester", "1040,800"); a, s, log = ask("Playtest this game: play it to the end and look for bugs. Write down what you find in the report."); st = state()["log"]; what = [x[0] + (str(x[1]) if x[0] == "coin" else "") for x in st]
    bugs = re.findall(r"ok   bug (.*)", log); close("Coin Yard"); return "won" in what and len(bugs) >= 1, f"{what} in {s:.0f} s, {len(bugs)} findings: {bugs}, said: {a[:200]!r}"
def until():
    """Waiting for something only a look can tell, doing something again and again, and a step that may not apply."""
    page("/traffic"); t = time.time(); r = dive("do", "maybe click \"Accept cookies\"\nwait until the traffic light is green 30", "none"); at = [x for x in state()["log"] if x[0] == "green"]
    late = time.time() - at[-1][1] / 1000 if at else -1; n = len([x for x in state()["log"] if x[0] == "press"])
    r2 = dive("do", "repeat 5 <<END\nclick \"Count\"\nwait 100ms\nEND", "none"); m = len([x for x in state()["log"] if x[0] == "press"]) - n; close("Traffic bench")
    return 0 <= late < 2 and m == 5 and r.startswith("done"), f"green seen {late:.1f} s after it came, pressed {m} of 5 times | {r[:120]!r} | {r2[:120]!r}"
CASES = {"until": until, "enter": enter, "flip": flip, "notes": notes, "long": long, "tester": tester}; good = 0; names = sys.argv[2:] or list(CASES)
for n in names:
    ok, say = CASES[n](); good += ok; print("PASS" if ok else "FAIL", f"{n:7}", say, flush=True)
print(f"{good}/{len(names)}")
