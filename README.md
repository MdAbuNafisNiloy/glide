# Nuvra

(Formerly Glide. The name comes from *nuvola*, Italian for cloud.)

A small, fast assistant that uses your computer for you. You talk (or type), it
opens apps and websites, clicks, types and scrolls, and talks back. It runs on
Linux Mint (and other Debian/Ubuntu-based Linux) and Windows 10/11, is written
in Rust, and works with whatever AI provider you choose.

Speech recognition and the voice run on your own computer (English only, small
models). Only the "thinking" goes to an AI provider, and Nuvra works hard to
keep those calls few and small.

## What's new in 0.3.0

- **New name.** Glide is now Nuvra. Your old settings, keys and voice files
  move over by themselves the first time Nuvra starts.
- **A little cloud at the top centre of the screen.** When Nuvra is idle you
  see only a small white cloud and a slim "Listening" chip under it. What you
  say appears in the chip word by word.
- **A slim task bar while it works.** It shows a timer ring, a voice wave, your
  task in bold, the current step ("Step 2 · Clicking OK"), a Voice / Type
  switch and a red Stop button (or press Esc twice). After "Done" it shrinks
  back to the cloud with a smooth animation.
- **A review card before anything risky.** Before it sends, posts, pays,
  deletes or installs, Nuvra pauses and shows a card under the bar: what it
  would press, what that does, which window, and a small picture of the exact
  button outlined in amber. Choose **Approve (Enter)**, **Do it myself** or
  **Cancel (Esc)**, or answer out loud.
- **Password prompts and lock screens** show a small "Paused" card. That part is
  yours; Nuvra carries on once it's closed.
- **Typing only when you want it.** Click the cloud (or press Ctrl+Space) and the
  bar opens with a text box. Enter sends it.
- **Themes.** Cloud (white) is the default. Settings → Theme also has Midnight
  glass, Pastel and High contrast. Themes change colours only; everything stays
  in the same place.
- **A new Settings window** ("control center") with tabs for Models, Keys,
  Voice, Behavior, Theme and Usage, and a cloud app icon.

## Earlier, in 0.2.0

- Its own blue pointer while it works, so you can see where it clicks.
- One voice download (the English speech model, about 40 MB). The reply voice
  uses your system voice.
- Starts as soon as you finish speaking, and queues what you say while busy.
- It doesn't hear itself, and ignores mumbles and filler words.
- No runaway loops: it stops after 3 failed steps in a row, after two rounds
  with nothing to do, or at the step limit, and tells you why.
- Models that answer in tool-call markup (like DeepSeek's DSML) are read
  correctly.
- Nuvra blanks itself out of screenshots, so the model never clicks it.

## Install

**Linux Mint / Debian / Ubuntu**

```
sudo apt install ./nuvra_0.3.0_amd64.deb
```

Then open **Nuvra** from the menu, or run `nuvra` in a terminal.

**Windows 10/11**

Unzip `nuvra-windows-x64.zip` anywhere (for example `C:\Nuvra`) and run
`nuvra.exe`. Keep the four `.dll` files next to it (they are the speech
library). No installer and no extra runtime are needed. Windows may show a
SmartScreen warning because the file isn't signed: choose *More info → Run anyway*.

## First run

1. Open **Settings → Keys**, open your provider and paste a key (Ctrl+V or right-click → Paste), then Add key and Save.
   You can add several keys per provider; Nuvra rotates through them and rests
   any key that hits a rate limit (429), runs out of credit (402) or is
   rejected (401/403).
2. Open **Settings → Models** and choose:
   - **Main model**: plans the steps. Example: provider *Meta Model API*,
     model `muse-ember-1.1`; or *OpenCode Go* with a model from its list.
   - **Decision model**: a cheap, fast yes/no and multiple-choice model that
     checks each step and finds buttons. Choose its format (OpenAI Decisions or
     Gemini Decisions) and model, e.g. Gemini `gemini-decision-1` or OpenAI
     `gpt-6-luna`. Choose *Off* to let the main model do everything.
   - Press **Fetch list** to see the models a provider offers. Model names are
     free text, so new models work the day they come out.
3. Click the cloud and turn the microphone on (or press **Ctrl+Space**). The first
   time, Nuvra downloads the English speech model `vosk-model-small-en-us-0.15`
   (about 40 MB) from `alphacephei.com`, once. That's the only download. It goes
   to `~/.local/share/nuvra/voice` (Linux) or `%LOCALAPPDATA%\Nuvra\voice`
   (Windows). The reply voice is your system voice (speech-dispatcher on Linux,
   the built-in Windows voice), so it needs nothing extra.
4. Press **Save**.

## Using it

- **The cloud**: click it to open the text box. Drag it to move it.
  Right-click it for Show the steps, Mute, Settings and Quit.
- **Ctrl+Space** (anywhere): open or close the text box.
- **On the task bar**: the timer ring at the left turns the mic on or off,
  Voice / Type switches between talking and typing, the up arrow shows the
  steps, the menu icon opens Settings, Stop stops.
- Just say or type what you want: "open YouTube and search lo-fi music",
  "reply to the last WhatsApp message saying I'll be late", "turn the volume up",
  "show me where the Wi-Fi settings are".
- While it works you can keep talking to add or change something ("use Brave
  instead"). Say **"stop"**, press **Stop**, or press **Esc twice** quickly to stop.
- Move your mouse or type yourself and Nuvra pauses until you stop.
- Before anything that sends a message, posts, pays, buys, deletes or can't
  be undone, Nuvra shows the review card: **Approve**, **Do it myself** or **Cancel** (or say yes / no).
- If your screen locks or a password prompt opens, Nuvra waits. Passwords,
  sign-ins and lock screens are always yours to type.
- **Settings → Behavior**: action speed (Deliberate, Balanced, Fast), daily
  spending cap, terminal commands, screenshot size, custom instructions are in
  **Models**.
- Settings shows today's spend at the bottom. Fill in your models' prices
  in **Settings → Usage** so it's accurate.

## Why it's fast and cheap

- **No model at all** for simple things: "open firefox", "go to github",
  "search YouTube for X", "new tab", "volume up", "scroll down", "type …" run
  instantly on your computer. "Open Spotify and then play my liked songs" runs
  the first half locally and sends only the rest to the model.
- **Reads the screen as text first.** Nuvra lists the buttons and fields of
  the active window (accessibility tree), which is a few hundred tokens instead
  of a screenshot. A small JPEG is sent only when that list is thin, when a
  step failed, or when the model asks to look. An unchanged screen is never
  sent twice.
- **One call plans many steps.** The main model returns a whole plan; Nuvra
  starts the first step while the rest is still streaming in.
- **Decision model checks the work.** After a step with an expected result,
  the decision model answers "is this now on screen?" (fractions of a cent,
  ~0.2 s). The main model is only called again if something went wrong. The
  decision model also picks the right button from the list, and can narrow a
  point on screen with three quick multiple-choice questions when nothing is
  labelled.
- **Plain questions skip the screen.** "What's 15% of 80?" goes straight to an
  answer with no screenshot.
- The system prompt never changes between calls, so providers that cache
  prompts (OpenAI, Anthropic, Gemini, DeepSeek, OpenCode Go) charge less for it.
- A daily cap (default $1) stops tasks before they cost more than you want.

## Providers

Built in (add more with *Add OpenAI-compatible provider*):

| Provider | Format | Notes |
|---|---|---|
| Meta Model API | OpenAI | `https://api.meta.ai/v1`, `muse-ember-1.1`, `muse-spark-1.1` |
| OpenCode Go | OpenAI + Decisions | `https://opencode.ai/inference/go/v1`; decisions at `/openai/v1/decisions` |
| OpenAI | OpenAI + Decisions | decisions model `gpt-6-luna` |
| Anthropic | Anthropic | prompt caching on |
| Google Gemini | Gemini + Decisions | decisions model `gemini-decision-1` |
| OpenRouter, Groq, DeepSeek, Mistral, xAI, Together, Fireworks, Cerebras | OpenAI | |
| Ollama, LM Studio | OpenAI | local, no key |

Keys can also come from environment variables:
`NUVRA_KEY_META=key1,key2`, `NUVRA_KEY_OPENCODE_GO=...` (provider id in
capitals, dashes as underscores).

## Where things are kept

| | Linux | Windows |
|---|---|---|
| Settings | `~/.config/nuvra/settings.toml` | `%APPDATA%\Nuvra\settings.toml` |
| Keys | `~/.config/nuvra/keys.toml` (only you can read it) | `%APPDATA%\Nuvra\keys.toml` (encrypted with your Windows login) |
| Log, usage, voice files | `~/.local/share/nuvra/` | `%LOCALAPPDATA%\Nuvra\` |

Keys are never written to the log; anything that looks like a key is masked.

## Tips for Linux Mint

- Cinnamon on X11 (the default) works best. On a Wayland session, clicking and
  typing depend on XWayland and screenshots use `grim` or `gnome-screenshot`.
- Chrome, Brave and other Chromium browsers only expose their buttons to
  accessibility when started with `--force-renderer-accessibility`. Without it
  Nuvra still works but sends screenshots more often (costs a bit more).
  Firefox, GTK and Qt apps work as is.
- The cloud and bar are see-through glass when a compositor is running (Cinnamon has one).
  You can turn the glass off in **Settings → Theme**.

## Command line

```
nuvra                     start Nuvra (the cloud)
nuvra run "<task>"        do a task from the terminal
nuvra selftest            check screen, input, accessibility, voice and keys
nuvra elements            list buttons and fields Nuvra sees in the active window
nuvra windows | apps      list windows / apps Nuvra can open
nuvra listen              print what the microphone hears
nuvra say "<text>"        test the voice
nuvra download-voice      fetch the speech model
```

## Testing without spending anything

`nuvra-mock` is a fake model server included in the source. Run it, then add a
provider with base URL `http://127.0.0.1:8787/v1` and decisions URL
`http://127.0.0.1:8787/v1/decisions`, no key. Every request Nuvra makes is
printed with its size, so you can see exactly what would be sent.

## Building from source

```
# Linux
sudo apt install build-essential pkg-config libx11-dev libxtst-dev libxi-dev \
  libxrandr-dev libxkbcommon-dev libasound2-dev libdbus-1-dev
cargo build --release

# Windows .exe from Linux
rustup target add x86_64-pc-windows-gnu && sudo apt install mingw-w64
cargo build --release --target x86_64-pc-windows-gnu
```
