"""Local speech to text for Updraft. Commands on stdin: start, stop, words TEXT. JSON lines on stdout.

After `start` the microphone stays open until `stop`: ready, level..., partial..., final, and so on.
A request is handed over after a short pause. When the person goes on speaking right after that, `more` says so
at once, and the next final holds everything they said, with "joined": true.

  py voice.py small.en            use the microphone
  py voice.py small.en --warm     get ready, but load the model only at the first start
  py voice.py small.en --wav f    feed a 16-bit wav instead, for tests
"""
import glob, json, os, queue, sys, threading, time, wave
import numpy as np

RATE, BLOCK = 16000, 512
GIVE_UP = 300                       # seconds without a voice
DONE, PLAIN, OPEN = 0.4, 0.65, 1.2  # silence that ends a request: a whole sentence, unclear, stops in the middle
JOIN = 1.1                          # going on within this long after that belongs to the same request
sys.stdout.reconfigure(encoding="utf-8")
lock, importing, using = threading.Lock(), threading.Lock(), threading.Lock()

def say(**k):
    with lock:
        print(json.dumps(k, ensure_ascii=False), flush=True)

model = live = vad = None  # `live` is a smaller model for the words shown while speaking, on PCs without a fast graphics card
fast, words, model_ready = False, "", threading.Event()
waiting, wanted = "--warm" in sys.argv, threading.Event()

def cuda_files():
    """The graphics card needs a few NVIDIA files. Other Python packages on this PC may have brought them along."""
    here = os.path.join(os.environ.get("LOCALAPPDATA", ""), "Programs", "Python", "*", "Lib", "site-packages")
    roots = [p for p in sys.path if p.endswith("site-packages")] + glob.glob(here)
    for r in roots:
        for d in (r"torch\lib", r"nvidia\cublas\bin", r"nvidia\cudnn\bin", "ctranslate2"):
            d = os.path.join(r, d)
            if glob.glob(os.path.join(d, "cublas64_12.dll")) or glob.glob(os.path.join(d, "cudnn64_9.dll")):
                os.add_dll_directory(d)
                os.environ["PATH"] = d + ";" + os.environ["PATH"]

def open_model(name, device):
    from faster_whisper import WhisperModel
    k = dict(device=device, compute_type="int8_float16" if device == "cuda" else "int8", cpu_threads=8)
    try:
        return WhisperModel(name, local_files_only=True, **k)
    except Exception:
        if device == "cuda":
            raise
        return WhisperModel(name, **k)

def on_processor():
    global model, live, fast
    model, fast = open_model(sys.argv[1], "cpu"), False
    try:
        from faster_whisper import WhisperModel
        live = WhisperModel("base.en", device="cpu", compute_type="int8", cpu_threads=4, local_files_only=True)
    except Exception:
        live = None

def load():
    global model, fast, vad
    try:
        with importing:
            import faster_whisper
            if waiting:
                import sounddevice
                from faster_whisper.vad import get_vad_model
                vad = vad or get_vad_model()
        # The graphics card is left alone until somebody talks.
        if waiting:
            wanted.wait()
        try:
            if os.environ.get("UPDRAFT_VOICE_CPU"):
                raise RuntimeError("asked not to")
            cuda_files()
            model = open_model(sys.argv[1], "cuda")
            decode(model, np.zeros(RATE, np.float32), 1)
            fast = True
        except Exception as e:
            print(f"speech on the processor: {str(e)[:160]}", file=sys.stderr, flush=True)
            on_processor()
            decode(model, np.zeros(RATE, np.float32), 1)
        model_ready.set()
        say(loaded="graphics card" if fast else "processor")
    except Exception as e:
        say(error=f"speech model: {e}")

def decode(m, audio, beam):
    seg, _ = m.transcribe(audio, language="en", beam_size=beam, temperature=0, condition_on_previous_text=False, vad_filter=False, without_timestamps=True, hotwords=words or None)
    seg = [s for s in seg if not (s.no_speech_prob > 0.7 and s.avg_logprob < -0.9)]
    return " ".join(s.text.strip() for s in seg).strip()

def text(audio, beam, small=False):
    global model
    with using if not (small and live) else threading.Lock():
        try:
            t = decode(live if small and live else model, audio, beam)
        except RuntimeError as e:
            # A game can take all the memory of the graphics card.
            print(f"speech moves to the processor: {str(e)[:160]}", file=sys.stderr, flush=True)
            on_processor()
            t = decode(model, audio, beam)
    # What Whisper hears in silence.
    low = t.lower().strip(" .!")
    return "" if low in ("", "you", "thank you", "thanks for watching", "bye") or (words and low == words.lower().strip(" .!")) else t

def pause(t):
    """How long a silence has to be after these words."""
    last = t.rstrip(" .").lower().split(" ")[-1]
    if t.endswith((",", "-", "...", "\u2026")) or last in ("and", "then", "the", "a", "an", "to", "of", "in", "on", "for", "with", "or", "but", "so", "my", "um", "uh", "because", "like", "is", "just", "if", "that's", "i"):
        return OPEN
    return DONE if t.endswith((".", "?", "!")) and " " in t else PLAIN

class Voices:
    """Tells voices from other noise, however quiet the microphone is."""
    def __init__(self):
        self.h = self.c = np.zeros((1, 1, 128), np.float32)
        self.tail = np.zeros(64, np.float32)
        self.floor, self.peak = 0.002, 0.0
    def boost(self, b):
        e = float(np.sqrt(np.mean(b * b)))
        # Follows quiet moments quickly and loud ones slowly, so speech hardly moves it.
        self.floor += (e - self.floor) * (0.2 if e < self.floor else 0.002)
        self.peak = max(float(np.abs(b).max()), self.peak * 0.995)
        return b * max(1.0, min(25.0, 0.002 / max(self.floor, 1e-6), 0.6 / max(self.peak, 1e-6)))
    def __call__(self, b):
        o, self.h, self.c = vad.session.run(None, {"input": np.concatenate([self.tail, b])[None], "h": self.h, "c": self.c})
        self.tail = b[-64:]
        return float(np.ravel(o)[0])

class NoOffset:
    """Some laptop microphones add a large constant to the signal, which hides speech from the detector."""
    def __init__(self):
        self.x, self.y = None, 0.0
    def __call__(self, b):
        x, y = float(b[0]) if self.x is None else self.x, self.y
        out = np.empty_like(b)
        for i, v in enumerate(b.tolist()):
            y, x = v - x + 0.995 * y, v
            out[i] = y
        self.x, self.y = x, y
        return out

class Source:
    def __init__(self, wav):
        self.q, self.wav, self.stop = queue.Queue(), wav, threading.Event()
        if wav:
            threading.Thread(target=self.feed, daemon=True).start()
        else:
            import sounddevice as sd
            self.s = sd.InputStream(samplerate=RATE, channels=1, dtype="float32", blocksize=BLOCK, callback=lambda d, n, t, st: self.q.put(d[:, 0].copy()))
            self.s.start()
    def feed(self):
        w = wave.open(self.wav)
        a = np.frombuffer(w.readframes(w.getnframes()), np.int16).astype(np.float32) / 32768
        a = a.reshape(-1, w.getnchannels()).mean(1)
        n = int(len(a) * RATE / w.getframerate())
        a = np.interp(np.linspace(0, len(a) - 1, n), np.arange(len(a)), a).astype(np.float32)
        i = 0
        while not self.stop.is_set():
            b = a[i:i + BLOCK]; i += BLOCK
            self.q.put(np.pad(b, (0, BLOCK - len(b))) + np.random.normal(0, 1e-4, BLOCK).astype(np.float32))
            time.sleep(BLOCK / RATE)
    def close(self):
        self.stop.set()
        if not self.wav:
            self.s.stop(); self.s.close()

def rest(on):
    """Give the graphics card back while nobody is talking to us."""
    if fast and model_ready.is_set():
        with using:
            try:
                model.model.load_model() if on else model.model.unload_model(to_cpu=True)
            except Exception as e:
                print(f"speech model {'load' if on else 'unload'}: {e}", file=sys.stderr, flush=True)

def listen(cancel, wav):
    global vad
    try:
        with importing:
            if vad is None:
                from faster_whisper.vad import get_vad_model
                vad = get_vad_model()
        src = Source(wav)
    except Exception as e:
        return say(error=f"microphone: {e}")
    say(ready=True)
    threading.Thread(target=rest, args=(True,), daemon=True).start()
    voices, pre, buf, hits, speech, quiet = Voices(), [], [], 0, False, 0
    began = heard = time.time()
    last_level = partial_at = loudest = 0.0
    told, busy, guess = False, threading.Event(), None
    kept, since, joined = None, 0, False  # what was handed over a moment ago, in case they go on
    clean = NoOffset() if sys.platform == "linux" else None

    def partial(a):
        try:
            t = text(a, 1, True)
            if t and not cancel.is_set() and busy.is_set():
                say(partial=t)
        finally:
            busy.clear()

    def finish(a, out):
        model_ready.wait(30)
        out.append(text(a, 5 if fast else 2) if model else "")

    try:
        while not cancel.is_set():
            now = time.time()
            try:
                raw = src.q.get(timeout=0.5)
                if clean:
                    raw = clean(raw)
                heard = now
            except queue.Empty:
                if now - heard > 3:
                    return say(error="The microphone stopped sending sound")
                continue
            b = voices.boost(raw)
            loudest = max(loudest, float(np.abs(raw).max()))
            p = voices(b)
            if now - last_level > 0.04:
                say(level=round(min(1.0, max(0.0, float(np.sqrt(np.mean(b * b))) - 0.004) * 9), 3)); last_level = now
            if not speech:
                pre = (pre + [b])[-16:]
                hits = hits + 1 if p > 0.5 else max(0, hits - 1)
                if kept is not None:
                    kept.append(b); since += 1
                    if since * BLOCK / RATE > JOIN and hits == 0:
                        kept = None
                if hits >= 3:
                    joined = kept is not None
                    if joined:
                        say(more=True)
                    speech, buf, quiet, partial_at, guess, kept = True, kept if joined else list(pre), 0, now, None, None
                elif now - began > GIVE_UP:
                    return say(final="")
                elif not told and now - began > 5 and loudest < 3e-5:
                    told = True; say(partial="No sound from the microphone")
                continue
            buf.append(b)
            quiet = 0 if p > 0.35 else quiet + 1
            still = quiet * BLOCK / RATE
            if quiet == 0:
                guess = None
            # Work the words out during the pause, so they are ready when it has lasted long enough.
            elif guess is None and still > (0.12 if fast else 0.18):
                busy.clear()
                guess = []
                threading.Thread(target=finish, args=(np.concatenate(buf), guess), daemon=True).start()
            if len(buf) * BLOCK / RATE > 28 and not guess:
                guess = []; finish(np.concatenate(buf), guess); still = OPEN
            if guess and still >= pause(guess[0]):
                if cancel.is_set():
                    return
                if guess[0]:
                    say(final=guess[0], joined=joined, after=round(still, 2))
                    kept, since = (buf, 0) if len(buf) * BLOCK / RATE < 24 else (None, 0)
                else:
                    # A cough or a door: carry on listening.
                    say(partial="")
                    kept = None
                speech, buf, pre, hits, began = False, [], [], 0, now
            elif quiet == 0 and model_ready.is_set() and not busy.is_set() and now - partial_at > (0.3 if fast else 0.45):
                partial_at = now; busy.set()
                threading.Thread(target=partial, args=(np.concatenate(buf),), daemon=True).start()
    finally:
        src.close()

if __name__ == "__main__":
    wav = sys.argv[sys.argv.index("--wav") + 1] if "--wav" in sys.argv else None
    threading.Thread(target=load, daemon=True).start()
    cancel, th = threading.Event(), None
    for line in sys.stdin:
        c = line.strip()
        if c.startswith("words "):
            words = c[6:]
        elif c == "start" and not (th and th.is_alive()):
            wanted.set()
            cancel = threading.Event()
            th = threading.Thread(target=listen, args=(cancel, wav), daemon=True); th.start()
        elif c == "stop":
            cancel.set()
            if th:
                th.join(2); th = None
            threading.Thread(target=rest, args=(False,), daemon=True).start()
        elif c == "quit":
            break
    cancel.set()
