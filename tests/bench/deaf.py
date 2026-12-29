"""Windows' screen feed can go silent for hours. Small changes must still be seen then, also after a pause.
usage: py deaf.py WORKDIR   (serve.py running, Updraft started with UPDRAFT_DEAF=1)"""
import os, re, sys, time
sys.argv = [sys.argv[0], sys.argv[1]]; W = sys.argv[1]
src = open(os.path.join(os.path.dirname(os.path.abspath(__file__)), "games.py"), encoding="utf-8").read().split("for m in sys.argv")[0]
exec(src)
for n in ("at first", "after a pause"):
    g = page("follow"); a = ",".join(map(str, area(g, 40, 70, 1100, 600))); r = dive("do", f"reflex follow #ffd23f in {a} for 3s", "none"); v = state()["log"][-4:-1]
    ok("ball", v and med(v) >= 90, f"{n}: on it {med(v)}% of the time")
    g = page("turns"); x = area(g, 40 + 245, 70 + 105, 1, 1); r = dive("do", f"click {x[0]},{x[1]}\nwait change 5", "none"); t = time.time() * 1000; s = state()
    ok("click", 0 < t - s.get("at", 0) < 700, f"{n}: noticed {t - s.get('at', 0):.0f} ms after it showed")
    
    if n == "at first": time.sleep(13.5)  # after 12 idle seconds the feed is let go
dive("do", "focus Updraft bench games\nkey alt+f4", "none"); print(f"{sum(res)}/{len(res)}")
