<div align="center">

<img src="assets/icon-256.png" width="112" alt="Glide logo">

# Glide

**Talk or type. Glide uses your computer for you.**

An open-source, voice-driven computer-use assistant for Linux and Windows.
Bring your own AI model; speech stays on your machine.

[![Build](https://github.com/MdAbuNafisNiloy/glide/actions/workflows/build.yml/badge.svg)](https://github.com/MdAbuNafisNiloy/glide/actions/workflows/build.yml)
[![Release](https://img.shields.io/github/v/release/MdAbuNafisNiloy/glide?color=7c5cff)](https://github.com/MdAbuNafisNiloy/glide/releases/latest)
[![License: MIT](https://img.shields.io/badge/license-MIT-22d3ee)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-Linux%20%7C%20Windows-4f7bff)

[Download](#install) · [Quick start](#quick-start) · [How it works](#how-it-works) · [Build from source](#build-from-source)

<img src="docs/screenshots/command.png" width="720" alt="The Glide command bar with recent tasks and suggestions">

</div>

---

## What it does

Say *"open YouTube and search lo-fi music"*, *"reply to the last WhatsApp
message saying I'll be late"* or *"turn the volume up"*. Glide opens apps and
websites, clicks, types and scrolls, and tells you what it's doing, while a
small orb waits at the top of your screen.

- **Voice or keyboard.** Speech recognition runs locally (Vosk, English). Press
  **Ctrl+Space** anywhere for the command bar, or say *"hey Glide, …"*.
- **Any AI provider.** OpenAI, Anthropic, Google Gemini, DeepSeek, OpenRouter,
  Groq, Mistral, xAI, Together, Fireworks, Cerebras, OpenCode Go, Meta, or a
  local model through **Ollama** or **LM Studio**. Any OpenAI-compatible
  endpoint works too.
- **Fast and cheap by design.** Simple commands run with no model at all. The
  screen is read as text (accessibility tree) before any screenshot is sent, and
  one model call plans several steps.
- **Safe by default.** Glide stops and shows you a review card, with a picture
  of the exact button, before it sends, posts, pays, deletes or installs
  anything. It never types passwords and waits at lock screens.
- **You stay in charge.** Move your mouse and it pauses. Press **Esc twice** and
  it stops. There's a daily spending cap.

## Screenshots

<table>
  <tr>
    <td width="50%"><img src="docs/screenshots/settings.png" alt="Settings overview with the setup checklist"><br><sub><b>Settings → Overview.</b> A setup checklist, today's spend, recent tasks and shortcuts.</sub></td>
    <td width="50%"><img src="docs/screenshots/activity.png" alt="The activity list of a finished task"><br><sub><b>Activity.</b> Every step of the current task, with Copy and Clear.</sub></td>
  </tr>
</table>

## What's new in 0.9.1

- **Live's actions run in the order it asked, once.** Live often sends a batch of 4–5 actions and then, before they finish, the same batch again. They all queued up and ran late, interleaved and twice: the email address was typed three times and Send was clicked before the text was in. Actions now run strictly in order, and a new batch cancels what's left of the previous one.
- Live is told to send one action at a time and never claim something is sent unless a result shows it.
- Every Live action logs how long it took and what it returned, to find what is still slow.

## What's new in 0.9.0: Gemini Live drives

- **Live does the work itself.** Gemini Live now has a full set of instant computer tools that need no other AI call:
  - `see_screen`: every button, link, field and menu of the active window with an id and position, plus the open windows;
  - `click`: by id (exact), by label ("Send"), or by x/y for canvases;
  - `type_text`, `press_keys`, `scroll`, `switch_window`, `draw`;
  - `open_app` and `open_url`, which reuse the open browser window.
- **The big model only helps.** Live hands a job to the planner model only for long work (more than about 15 steps, long writing, several apps) or after the same part fails twice with its own tools.
- **One pair of hands.** Live's tool calls run one at a time, never on top of each other or of a running task.
- An identical action three times in 10 s is refused as a loop.

## What's new in 0.8.3

- **No more terminals.** Asked to open a drawing app, Live clicked around the dock and then opened a terminal 5 times to type `pinta || drawing`. Live now has an `open_app` tool that uses Glide's own launcher (finds the installed app, or focuses it if it's open). Terminal shortcuts, the Super key and shell commands from Live are refused.
- **No repeated bursts.** The same burst of clicks sent again within 10 s is refused, and Live is told to look at the screen and try something else.

## What's new in 0.8.2

- **Gemini Live stays on.** Stopping Live (the island's stop button, the menu, or the words "stop live") used to switch it off for good, and Glide fell back to the small offline recognizer, which mishears a lot ("delete the unsaved files" became "remove that are out on sept files"). Stopping now lasts only until Glide restarts, a dropped connection reconnects by itself after 15 s, and the island says "Local mic · Live offline" whenever the offline recognizer is the one listening. Updating switches Live back on.

## What's new in 0.8.1

- **Gemini Live does the quick steps itself.** Live is always connected and sees the screen twice a second, so clicking a button, typing into a field, pressing keys, scrolling or a short drawing happens right away. It points on the 0-1000 grid, Glide converts that to exact pixels, and Live checks the next frames. The planner model only gets big jobs (several apps, long forms, more than ~10 steps).
- **One request, one task.** Live sometimes sent the same request 8 times in 20 seconds, and each copy killed the one before, so a tab switch took 25 s. Repeats within 20 s are now dropped.
- **No more text box over your apps.** Live's own replies (even a literal `<no speech>`) used to pop up in a card over the app. They now only go to the log; the card shows only when you ask Glide to show something.
- **Follow-ups no longer kill the task.** "Finish it" or "make it bigger" while a task runs is added to that task.
- **Faster in apps that draw their own buttons** (Photopea, games, canvases): Glide no longer waits 1.6 s for a button list that will never come.
- `double_click`, `right_click` and `triple_click` from the model now work.

## What's new in 0.8.0: a new working method

Hear → Gate → See → Plan once → Ground → Act → Check.

- **Plans the whole task in one go.** The main model now writes the full plan at once, including steps on screens that haven't appeared yet ("click Compose", "click To"). It is only asked again when a step fails, at most 8 times per task. Before, it was asked again after nearly every step.
- **Sees the screen properly.** The planner gets the active window at native resolution with every button and field drawn as a numbered box, plus the same numbered list as text.
- **Finds things fast.** A named target is matched against the window's elements (0 ms). Glide waits for it while the page is still loading, then takes one look at the numbered screenshot (one cheap decision call), then searches a grid as a last resort.
- **Waits for the screen, not the clock.** After a click or an open, Glide waits until the screen stops changing instead of a fixed 0.6–4 s sleep.
- **Never goes in circles.** A step that already ran in two earlier rounds on the same window is blocked, and the model has to try something else. After two such blocks the task stops with a clear message.
- **Follow-ups just work.** For 10 s after a task, what you say next skips the noise check ("make it bigger", "the second one").
- **Live sees more.** Its screen video is now 2 fps at 1024 px. It uses that only to understand you; it never clicks.
- **Every task logs where its time went** (planning, finding, acting, number of calls).
- **`glide bench`** runs five everyday tasks (or yours) and prints time, number of model calls and cost for each, saved to `bench.txt`, so every change can be measured.

## What's new in 0.7.4

- **Live is the ears, Glide does the work.** Gemini Live used to click by guessing pixel positions from a blurry 768-pixel picture of your screen it got once a second, with no checking, so it clicked off screen and typed the same thing three times. Live now only listens and filters. Every computer request goes to Glide's own engine, which clicks real buttons by id, reuses open apps, opens things while you're still talking, and checks each step.
- **A new request replaces the running task**, with Live too.
- **What Live heard and every tool it called is in the log.**

## What's new in 0.7.3

- **Starts before you finish talking.** Say "open gmail and write a mail to Sam": Gmail is already opening while you're still saying the rest, and the task picks up that same tab instead of opening another one. Works with Live and with the local recognizer.
- **Ignores noise and chatter.** Anything heard that isn't an obvious command ("open…", "play…", "write…") is checked by the cheap decision model first. It has to be at least 75% sure the words were meant for Glide, or nothing happens. Noise no longer shows up as text on the island, and misheard filler like "open from" never launches an app.
- **Gemini Live is the default voice.** Glide connects to Live at start-up. If Live can't connect (no key, bad model, no network) it falls back to the local recognizer instead of going deaf.
- **No more frozen desktop.** The island used to redraw as fast as the GPU allowed while working, and nonstop while listening, which made the mouse and the whole screen stutter. Redraws are now capped (about 30 fps while working, 12 fps while listening).
- **The mouse stays on screen.** Every point the model gives is clamped to the screen, and drawing strokes are kept inside the app's window.
- **A crash inside a task ends the task** instead of leaving Glide stuck "working", and the mouse button is always released at the end.
- **Better logs.** Every step, replan and result goes into `glide.log`, so a bad run can be traced.

## What's new in 0.7.2

- **Listens while it works.** Glide says one line when a task starts and then stays quiet until it's done, so the mic is never shut while you talk.
- **Stop means stop.** "stop drawing", "okay stop", "that's enough" and "cancel that" stop the task.
- **New command, new task.** A new request mid-task replaces the running one instead of waiting in a queue.
- **Drawings finish.** A drawing gets two passes and ends, instead of running until the step cap.
- **No stuck mouse button.** A stroke always releases the button, even if it fails halfway.
- **Silent by default.** It listens, shows text and acts; turn voice replies back on in Settings → Voice.
- **Plays the first match.** "Play X" opens YouTube videos-only results and plays the first one, no re-searching.
- **No more pile of tabs and windows.** An app that's already running is brought to the front instead of launched again, and later pages in a task load in the same browser tab.
- **Sees web pages and canvases.** When a browser or drawing app is in front, the model gets the screenshot too (only the changed part when little changed), not just the element list.
- Models that reject `reasoning_effort: none` now step to `minimal` before `low`.

## What's new in 0.6

- **Much faster & snappier.** Lazy pixel capture (no screen grab when accessibility suffices), parallel speculative screen reading during routing, cached Linux AT-SPI lookups, Gemini `thinkingBudget: 0` fast mode, universal JSON mode with auto-fallback, clipboard-accelerated typing, sentence-streaming spoken answers, and subtle synthesized sound cues (earcons).
- **Zero-cost Routines & expanded local fast path.** Multi-clause local chaining (*"open Firefox, go to GitHub, and search glide"*), instant local math & unit conversions, time/date/battery answers, window snapping (`maximize`, `minimize`, `snap left/right`), and direct local `"click <button>"`. Say *"save that as work mode"* (or let Glide auto-learn repeated workflows) to replay multi-step tasks in <100 ms for $0.
- **Much higher accuracy.** Screenshots sent to vision models get **Set-of-Mark** numbered tags (`[1]`, `[2]`), small UI changes send **diff-cropped** images, Chromium-based browsers auto-launch with `--force-renderer-accessibility`, and icon-only buttons & input values are read from accessibility.
- **Multi-engine voice & noisy-room modes.** Choose **Vosk Small**, **Vosk Accurate**, offline **`whisper.cpp`**, or ultra-fast **Cloud Whisper** (Groq/OpenAI), with adaptive VAD noise gating and three activation modes: **Always listening**, **Wake word + follow-up conversation window**, or **Push-to-talk**.
- **Feels like a real assistant.** Persistent personal **Memory** (*"remember that I prefer Brave"*), rolling 15-minute session context for natural follow-ups, **Proactive timers, reminders & window watchers** (*"remind me in 10 minutes…"*, *"tell me when this finishes"*), opt-in privacy-guarded clipboard quick-action pills, and the click-through **"Guide me"** visual highlight ring.

## What's new in 0.5.1

- **It answers you.** "Hello", "thanks" and "what can you do" get an instant
  spoken reply. Every task says its first step out loud straight away and
  speaks its final answer.
- **It acts on what you say.** Sentences are no longer thrown away for not
  starting with a command word. The decision model checks each one and only
  ignores speech that wasn't meant for Glide (TV, someone else, garbled audio).
- **Glide's own pointer is back,** redesigned as a violet arrow with a "Glide"
  name tag. It glides to every spot Glide clicks.

## What's new in 0.5

- **The island.** Glide now sits as a small black pill at the top of the screen.
  A glowing core shows its state. While it works, the island grows to show the
  current step and a live timer, with a stop button. Click it for the full step list.
- **Fast replies.** Glide asks the main model to keep hidden reasoning short
  (`reasoning_effort: low`). It stops asking providers that don't support this.
  The prompt is about half as long, and replies are capped at 600 tokens.
  Glide plans the whole task in one reply. The decision model checks each
  step, so the main model is only called again when something goes wrong.
- **Your real mouse moves.** The pointer glides to each target, clicks there
  and stays, so you can watch it work.
- **Moving your mouse no longer stops it.** Only a real click or key press
  pauses Glide, and only for a moment. It then looks again and carries on
  with the same plan. You can turn the pause off.
- **It keeps listening while it works.** It no longer reads every step aloud
  (that was deafening the mic). Any clear sentence while it works is taken as
  a correction or the next task.
- **Far fewer questions.** Harmless commands and everyday buttons (Settings,
  Accept cookies, Install) never ask. *Ask before* has three levels:
  - sending, paying or deleting (default)
  - only paying or deleting
  - never
- **New voices.** There are three choices:
  - a cloud voice streamed as it's made (Gemini or any OpenAI-compatible speech API), with a style you can describe
  - a better offline Piper voice
  - a *Test voice* button to try them
- **Starts with your computer** (Settings → Behavior), so you never have to open it.
- Opening a link in a browser that's already open no longer waits five seconds.

## What's new in 0.4

- **New name and look.** Nuvra is Glide again, with a new paper-plane logo, a
  violet-to-cyan orb in place of the cloud, and a new default **Glide dark**
  theme (Daylight, Pastel and High contrast are still there).
- **A smarter command bar.** Open it with Ctrl+Space or a click on the orb.
  Your recent tasks and a few ideas appear under it, filtered as you type.
  Pick one with **↑ / ↓** and **Enter**.
- **Task history.** Recent tasks are kept on your computer (`history.txt`) so you
  can run them again in one click. You can clear it from Settings.
- **Settings, redesigned.** Settings now has a sidebar and a new **Overview**
  page: a checklist (AI key, speech model, microphone, hotkey) with one-click
  fixes, today's spend against your cap, recent tasks, and a shortcuts card.
  It opens on its own the first time you start Glide.
- **API keys page.** Search the providers. The ones you use are listed first.
- **Activity.** Copy the whole task log as text, or clear it.
- **Installers.** A `.deb` for Debian, Ubuntu and Mint, plus a Windows
  installer and a portable zip, all built by GitHub Actions.
- Old Nuvra settings, keys and voice files move over by themselves on first start.

## Install

Get the latest files from **[Releases](https://github.com/MdAbuNafisNiloy/glide/releases/latest)**.

**Linux Mint / Ubuntu / Debian (x64)**

```bash
sudo apt install ./glide_0.5.1-1_amd64.deb
```

Then open **Glide** from the menu, or run `glide`.

**Windows 10 / 11 (x64)**

- **Installer:** run `Glide-Setup-0.5.1-x64.exe`. It doesn't need admin rights,
  and it can start Glide when you sign in.
- **Portable:** unzip `Glide-0.5.1-windows-x64-portable.zip` anywhere and run `glide.exe`.

The builds aren't code-signed yet, so Windows SmartScreen may warn you. Choose
*More info → Run anyway*.

## Quick start

1. **Add a key.** Glide opens **Settings → Overview** on first start. Click
   **Add key**, pick your provider and paste a key. You can add several; Glide
   rotates through them and rests one that hits a rate limit.
   *No key?* Use Ollama or LM Studio locally, or try commands like
   "open firefox" that need no model.
2. **Pick models** in **Settings → Models**:
   - **Main model** plans the steps (for example a GPT, Gemini or Claude
     model, `deepseek-chat`, or a local model).
   - **Decision model** (optional) is a cheap, fast model that checks each step
     and finds buttons, so the main model is called less often.
   - **Refresh** lists the models a provider offers. Model names are free text,
     so new models work the day they come out.
3. **Turn on voice.** Click **Download** next to *Speech model* (about 40 MB,
   once), then talk. Or just press **Ctrl+Space** and type.

## Using Glide

| | |
|---|---|
| **The orb** | Click it to open the command bar, drag it to move it, right-click for Activity, the mic, Settings and Quit. |
| **Ctrl+Space** | Opens or closes the command bar from anywhere. You can change it in Behavior. |
| **↑ / ↓, Enter** | Pick a recent task or idea under the command bar. |
| **While it works** | Keep talking to change things ("use Brave instead"). Say *stop*, press **Stop**, or press **Esc twice**. |
| **Your mouse moves** | Glide pauses until you're done. |
| **Review card** | Before anything risky: **Approve (Enter)**, **Do it myself**, or **Cancel (Esc)**. You can also answer out loud. |
| **Lock screen / password prompt** | Glide waits. Passwords are always yours to type. |

## How it works

```
 you ──voice/text──▶ local commands ──(no model needed)──▶ done
                         │
                         ▼
               read the screen as text  ──thin?──▶ small JPEG screenshot
                         │
                         ▼
              main model plans N steps  ◀──── only when something went wrong
                         │
                         ▼
        act (click / type / scroll) ──▶ decision model: "is it on screen now?"
```

- **No model for simple things:** "open firefox", "go to github", "search
  YouTube for X", "new tab", "volume up", "scroll down", "type …".
- **Text before pixels:** the buttons and fields of the active window are read
  through accessibility (AT-SPI on Linux, UI Automation on Windows). That costs
  a few hundred tokens; a screenshot is sent only when needed, and never twice
  for an unchanged screen.
- **One call, many steps:** the plan streams in, and Glide starts on step 1
  while the rest arrives.
- **Prompt caching:** the system prompt never changes, so providers that
  cache prompts charge less.
- **Daily cap:** $1 by default. Fill in model prices in **Usage** to make it accurate.

## Privacy

- Speech recognition and the reply voice run **on your computer**.
- Only the planning goes to the AI provider **you** choose, or stays local with
  Ollama or LM Studio.
- Glide hides itself from its own screenshots.
- Keys live in `keys.toml`, readable only by you (encrypted with your Windows
  login on Windows). Anything that looks like a key is masked in the log.

| | Linux | Windows |
|---|---|---|
| Settings and keys | `~/.config/glide/` | `%APPDATA%\Glide\` |
| Log, usage, history, voice | `~/.local/share/glide/` | `%LOCALAPPDATA%\Glide\` |

Keys can also come from environment variables: `GLIDE_KEY_OPENAI=key1,key2`
(the provider id in capitals, with dashes as underscores).

## Tips for Linux

- Cinnamon, GNOME or KDE on **X11** work best. On Wayland, clicking and typing
  go through XWayland, and screenshots need `grim` or `gnome-screenshot`.
- Chromium-based browsers only expose their buttons when started with
  `--force-renderer-accessibility`. Without it Glide still works but sends
  screenshots more often. Firefox, GTK and Qt apps work as they are.
- The orb and bar are see-through glass when a compositor is running. You can
  turn this off in **Appearance**.

## Command line

```
glide                     start Glide (the orb)
glide run "<task>"        do a task from the terminal
glide selftest            check screen, input, accessibility, voice and keys
glide elements            list the buttons and fields Glide sees in the active window
glide windows | apps      list windows / apps Glide can open
glide listen              print what the microphone hears
glide say "<text>"        test the voice
glide download-voice      fetch the speech model
```

## Testing without spending anything

`glide-mock` is a fake model server that ships with Glide. Start it, then add a
provider with base URL `http://127.0.0.1:8787/v1` and decisions URL
`http://127.0.0.1:8787/v1/decisions`, and no key. It prints every request with
its size, so you can see exactly what Glide would send.

## Build from source

You don't have to build it yourself: every push is built by
[GitHub Actions](.github/workflows/build.yml), and a `v*` tag publishes a release.
To build locally:

```bash
# Linux
sudo apt install build-essential pkg-config libx11-dev libxtst-dev libxi-dev \
  libxrandr-dev libxkbcommon-dev libasound2-dev libdbus-1-dev libxdo-dev
cargo build --release
cargo install cargo-deb && cargo deb      # optional: make a .deb

# Windows (MSVC toolchain)
cargo build --release
```

The logo lives in [`assets/logo.svg`](assets/logo.svg).
[`assets/make_icons.py`](assets/make_icons.py) renders the PNG and `.ico`
files (it needs Pillow).

## Contributing

Issues and pull requests are welcome, especially from people testing on
real hardware: Windows, Wayland, other desktops, microphones and providers.
[TESTING.md](TESTING.md) lists what has and hasn't been tested yet.

## License

[MIT](LICENSE) © Glide contributors
