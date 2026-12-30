# Updraft

Claude on your desktop: its own glowing cursor, notes beside your windows, and native-speed computer use.
Runs on your Claude Code sign-in, no API key needed. Other models work with a key: see [Other models](#other-models).

## Use

Start `Updraft.exe`, then:

| | |
|---|---|
| **Ctrl+Space** | open the prompt bar; type and press Enter |
| microphone in the bar | talk instead (it turns into a send arrow once you type); it keeps listening after each task until you press stop, start typing, or say nothing for five minutes |
| **Esc Esc** or the stop button | stop at once |
| drag a note | keep it; other notes clear when the next task starts |
| hover a note, X | dismiss it |

You can talk or type to it while it works:

- a question gets a short answer in a bubble under the logo, and the job carries on
- "open the calculator" or another quick job is done on the side, then it returns to the window it was working in
- "when you're done, open Spotify" waits its turn
- "forget that, ..." drops the job; "stop" stops it
- when it asks Allow / No, you can say yes or no

In a feed of videos (TikTok, Shorts, Reels), "scroll" goes to the next one at once.

## Long jobs

For anything longer Claude writes a plan, ticks the steps off, and jots down what it will need later. When the conversation gets long it moves to a fresh one in the middle of the job and carries on from the plan, so a long job stays as quick at the end as it was at the start. It does not call a job finished while a step is still open.

"Wait until the download is done" or "tell me when they reply" works for anything that can be seen: a small, cheap model watches the screen, and looks again as soon as something on it changes.

## Mistakes

When something goes wrong, or you say it did, Claude finishes the task first and then looks back at what happened. What it learned goes into `lessons.md` as one line for that app or site ("Noted for next time"), and comes along whenever that app or site is on screen. Edit or delete lines freely. You can also just tell it: "remember that ...".

Say "right-click drag" for drags with the right button, such as drawing arrows on a chess board or turning a camera.

## Games

For anything too quick for a reply, Claude hands over to a reflex: click whatever has this colour, press a key when something reaches a line, follow a target. Those react in 10 to 25 ms and stop when you press Esc twice, move the mouse, or another window comes up. They are for single-player and practice games; Claude is told not to use them against real people online.

Ask it to playtest a game or an app and it plays with timed key presses, watches short films of what happens, and collects what it finds in a report with a picture for each finding (`playtests/`). It repeats a problem before it reports it, and corrects a finding that turns out to be something else.

Every shell command (`run`) waits for you to click Allow, with the command shown in full. Claude is also told to ask with Allow / No before it sends something to people, pays, or deletes for good, and never to type passwords; those two are instructions to the model, not a lock. A model can still open a terminal window and type into it.

## Inside Claude Code

`dive mcp` is an MCP server with two tools, `act` and `look`:

    claude mcp add --scope user updraft -- "%USERPROFILE%\Desktop\Updraft\target\release\dive.exe" mcp

## Other models

The setup page opens on the first start, and again with `dive setup`. There you keep Claude on your Claude Code sign-in, or give an API key for another model: OpenCode Go, OpenRouter, OpenAI, DeepSeek, Ollama, or any other OpenAI-compatible address.

- The key is kept in `api_key` beside `config.json` (readable only by you on Linux), and is sent only to the service it was saved for.
- Pick a model that can see pictures and use tools. Without pictures it works from labels and on-screen text only.
- What is on your screen goes to that service. Read its terms; some plans are meant for coding tools only.
- Web search and Claude Code's file tools are only there with Claude; `run` still works.
- `wait until` uses the same model as everything else.

The settings behind it are `provider` (`claude` or `api`), `api_base`, `api_model`, `api_vision`, `api_thinking` (`false` turns thinking off, for quicker replies) and `api_key_file`.

## Command line

`dive ask "TASK"`, `dive do "SCRIPT"`, `dive look`, `dive stop`, `dive quit`. Run `dive help` for the rest and `dive prompt` for the action language.

## Settings (`config.json`)

| key | default | |
|---|---|---|
| `hotkey` | `ctrl+space` | |
| `model` | `claude-sonnet-5-6` | `claude-haiku-5-5` uses less of your plan |
| `effort` | `low` | thinking level for routine tasks |
| `careful_effort` | `medium` | thinking level when Claude decides a task needs care (games, puzzles, choices). `high` takes about twice as long and was no more accurate in chess tests; `off` turns this off |
| `instant` | `true` | `false` sends every request to Claude |
| `cursor` | `clay` | also `rust`, `cocoa`, `ivory` |
| `scale` | `0` | size of the overlay, 0 = automatic |
| `show_in_recordings` | `false` | `true` lets screenshots and recordings see the overlay; Claude's own screenshots then contain it too |
| `learn` | `true` | `false` stops it from looking back at mistakes |
| `keep_listening` | `true` | `false` turns the microphone off after each request |
| `voice_model` | `small.en` | local Whisper model, audio never leaves the PC |

Change one with `dive set KEY VALUE`; the hotkey and scale need a restart (`dive quit`).

## How it is fast

- Plain requests such as "open Chrome", "make a new tab", "go to youtube.com", "volume 30", "what time is it" or "open Chrome and go to YouTube" run on the spot without asking Claude (`src/quick.rs`). Anything not matched exactly goes to Claude.
- The screen is mirrored on the GPU while a task runs, so a look costs about 20 ms.
- After each action it watches what changes. What moves by itself, such as a video, an animated wallpaper or a running game, does not count; a loading wheel in the page or the tab does. So it goes on about 0.2 s after a page is done, and does not go on while one is still loading.
- If Windows' screen feed goes silent while the screen is changing, plain grabs take over until it recovers.
- Buttons and fields come from Windows accessibility data with exact positions; on-screen text recognition and plain sight fill the gaps.
- Claude writes a whole flow as a short script, and each line runs while the next is still being written.
- Routine steps run at low effort. When a task turns on judgement, Claude writes `careful` and the rest of that task runs at a higher thinking level (`careful deep` when you ask it to take its time).
- Claude waits for a change (`wait change`, `wait turn`, `wait until`) instead of for a number of seconds.
- One Claude Code process stays warm between tasks, and a long conversation is swapped for a fresh one while nothing is going on.
- Speech is written out on the graphics card while you are still pausing, so a request goes off about 0.4 s after your last word (about 1.3 s without a suitable card). It waits longer when you stop in the middle of a sentence, and takes the request back when you go on talking.

## Limits

Main monitor only. Claude needs about a second per reply; a reflex covers quick reactions, but only to colours and movement, so it does not play a shooter or a platformer for you. Windows blocks control of apps running as administrator unless Updraft also runs as administrator. Voice needs Python with `faster-whisper`; the graphics card is used when NVIDIA's cuBLAS and cuDNN files are there, for example from PyTorch.

## Linux

For X11 desktops with compositing on (developed on XFCE). Wayland sessions are not supported.

Build (Debian, Devuan, Ubuntu):

    sudo apt install build-essential libgtk-3-dev at-spi2-core
    cargo build --release

Sign Claude Code in once (run `claude`, then `/login`), then start `target/release/Updraft`. The command line client is `target/release/dive`, and Claude Code can use it with:

    claude mcp add --scope user updraft -- /path/to/Updraft/target/release/dive mcp

Optional: `tesseract-ocr` for reading on-screen text, and `wpctl` or `pactl` for volume.

Voice (a graphics card is not needed; on the processor `base.en` answers sooner than the default `small.en`):

    sudo apt install python3-venv libportaudio2
    python3 -m venv .venv
    .venv/bin/pip install faster-whisper sounddevice

What differs from Windows:

- Buttons and fields come from AT-SPI accessibility data. Chromium and Electron apps that were already running need `--force-renderer-accessibility`; apps Updraft starts itself get `ACCESSIBILITY_ENABLED=1`.
- `run` uses bash instead of PowerShell.
- The overlay is drawn on the CPU, and the frosted glass is a solid warm pill.
- X11 cannot hide a window from capture, so your own screenshots and recordings show the overlay.
- The scripts in `tests/bench` drive Windows only.
- Long jobs, playtesting and the new way of waiting were written on Windows. On Linux they have been type-checked, not run.

## Build and test

    cargo build --release
    cargo test --lib
    py tests/bench/serve.py WORKDIR/state.json      # then, in another terminal:
    py tests/bench/run.py WORKDIR                   # HARD=1 for the harder set
    py tests/bench/quick.py WORKDIR                 # instant commands and page waits
    py tests/bench/switch.py WORKDIR                # stays out of windows the user switched to
    py tests/bench/fresh.py WORKDIR                 # Claude's picture matches the real screen
    py tests/bench/games.py WORKDIR                 # reflexes and waiting for a turn
    py tests/bench/side.py WORKDIR                  # interruptions in the middle of a job
    py tests/bench/learn.py WORKDIR                 # one mistake, then right the next time
    py tests/bench/edges.py WORKDIR                 # giving way to the person
    py tests/bench/waits.py WORKDIR                 # notices when a page is done, also on a screen that never rests
    py tests/bench/deaf.py WORKDIR                  # the same while Windows' screen feed is silent (UPDRAFT_DEAF=1)
    py tests/bench/more.py WORKDIR                  # links, feeds, notes, a long job, playtesting

`cargo build --release --bin Updraft` rebuilds only the app and leaves `dive.exe` as it is. Set `UPDRAFT_LESSONS` to another file while testing, so that nothing ends up in your own `lessons.md`.
