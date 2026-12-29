# Updraft

Claude on your desktop: its own glowing cursor, notes beside your windows, and native-speed computer use.
Runs on your Claude Code sign-in. No API key.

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

## Mistakes

When something goes wrong, or you say it did, Claude finishes the task first and then looks back at what happened. What it learned goes into `lessons.md` as one line for that app or site ("Noted for next time"), and comes along whenever that app or site is on screen. Edit or delete lines freely. You can also just tell it: "remember that ...".

Say "right-click drag" for drags with the right button, such as drawing arrows on a chess board or turning a camera.

## Games

For anything too quick for a reply, Claude hands over to a reflex: click whatever has this colour, press a key when something reaches a line, follow a target. Those react in 10 to 25 ms and stop when you press Esc twice, move the mouse, or another window comes up. They are for single-player and practice games; Claude is told not to use them against real people online.

Claude asks with Allow / No before it sends something to people, pays, or deletes for good. It never types passwords.

## Inside Claude Code

`dive mcp` is an MCP server with two tools, `act` and `look`:

    claude mcp add --scope user updraft -- "%USERPROFILE%\Desktop\Updraft\target\release\dive.exe" mcp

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
| `voice_model` | `small.en` | local Whisper model, audio never leaves the PC |

Change one with `dive set KEY VALUE`; the hotkey and scale need a restart (`dive quit`).

## How it is fast

- Plain requests such as "open Chrome", "make a new tab", "go to youtube.com", "volume 30", "what time is it" or "open Chrome and go to YouTube" run on the spot without asking Claude (`src/quick.rs`). Anything not matched exactly goes to Claude.
- The screen is mirrored on the GPU while a task runs, so a look costs about 20 ms and waits end the moment the picture settles.
- If Windows' screen feed goes silent while the screen is changing, plain grabs take over until it recovers.
- Buttons and fields come from Windows accessibility data with exact positions; on-screen text recognition and plain sight fill the gaps.
- Claude writes a whole flow as a short script, and each line runs while the next is still being written.
- Routine steps run at low effort. When a task turns on judgement, Claude writes `careful` and the rest of that task runs at a higher thinking level (`careful deep` when you ask it to take its time).
- Claude waits for a change (`wait change`, `wait turn`) instead of for a number of seconds.
- One Claude Code process stays warm between tasks, and a long conversation is swapped for a fresh one while nothing is going on.
- Speech is written out on the graphics card while you are still pausing, so a request goes off about 0.4 s after your last word (about 1.3 s without a suitable card). It waits longer when you stop in the middle of a sentence, and takes the request back when you go on talking.

## Limits

Main monitor only. Claude needs about a second per reply; a reflex covers quick reactions, but only to colours and movement, so it does not play a shooter or a platformer for you. Windows blocks control of apps running as administrator unless Updraft also runs as administrator. Voice needs Python with `faster-whisper`; the graphics card is used when NVIDIA's cuBLAS and cuDNN files are there, for example from PyTorch.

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

`cargo build --release --bin Updraft` rebuilds only the app and leaves `dive.exe` as it is. Set `UPDRAFT_LESSONS` to another file while testing, so that nothing ends up in your own `lessons.md`.
