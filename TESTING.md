# What was and wasn't tested

## 0.6.0
- Implemented the full v0.6 "Jarvis Engine" update locally (per project convention, compilation and unit tests run on GitHub Actions rather than locally).
- Added unit tests covering multi-clause local chaining, math/unit evaluation, timer/reminder parsing, procedural routine `{slot}` templates, personal memory formatting, privacy-guarded proactive clipboard classification, Set-of-Mark/grid rendering, earcon PCM synthesis, VAD & WAV encoding, new native plan actions, and Wake-Word / Follow-Up / Push-to-Talk voice filtering.
- Needs desktop verification after CI builds the `.deb` / `.exe`:
  - Live `whisper.cpp` / Cloud Whisper STT and Push-to-Talk key tracking.
  - Guide-Me click-through highlight ring on X11 and Windows.
  - Proactive Island timer countdown badge and clipboard quick-action pills.
  - Real-world latency & cost benchmark against v0.5.1.

## 0.5.1
- Checked on the developer's own desktop with the installed 0.5.0. Through the
  command line, "hello" got a reply, "open the system settings" opened it, and
  "open the text editor and write hello world" typed it in about 10 s.
- The app was also run with a scripted microphone, and a spoken task ran end
  to end.
- Found: the voice filter dropped "hello" and other sentences, and nothing was
  said for quick tasks. Both are fixed in 0.5.1. The fixes are only checked by
  CI, not yet on a desktop.

## 0.5.0
- Built and unit-tested by GitHub Actions only (nothing compiled locally).
- Not yet tried on a real desktop, so these are untested:
  - the island
  - real-mouse clicks
  - no pause on mouse movement
  - listening while busy
  - `reasoning_effort` and its fallback
  - the cloud voice (OpenAI and Gemini streaming)
  - the new Piper voices
  - start at sign-in on Linux and Windows

## 0.4.0 (Glide)
- Every push is compiled and unit-tested on Linux, and compiled on Windows, by
  GitHub Actions. The README screenshots are taken from that Linux build running
  under Xvfb (no compositor, so without the glass look).
- Not yet tried on a real desktop: the new command bar suggestions and arrow
  keys, the Settings sidebar and Overview checklist, the Windows installer.

## 0.3.0 (as Nuvra)

Nuvra was built and tested on a Linux test machine (Xvfb, Openbox, picom
compositor, GTK test form, AT-SPI) against a local mock AI server. No paid API
was called and no other AI tool or model was used to build it.

## Tested and working
- Linux build and .deb; Windows exe cross-compiles.
- The cloud and Listening chip, the task bar, the review card with its
  picture of the button, the password pause card, the text box, the step
  panel, the right-click menu, Settings, the theme picker and all four themes,
  and the shrink back to the cloud after "Done" (see the screenshots folder).
- Moving old Nuvra settings over to Nuvra on first start.
- Full voice task with a scripted microphone and a silent test voice: one
  spoken sentence became one task, which typed into a form and pressed OK.
- Echo: everything Nuvra "said" was played back into the mic; none of it
  became a task (muted while speaking, then dropped as its own voice).
- Junk: one-word and low-confidence lines (them, but, nope, parameter,
  watching, hello) were all ignored.
- DeepSeek-style DSML replies were parsed and run, and no markup was shown or spoken.
- Lock screen (a fake Cinnamon screensaver window) and a password prompt
  ("Authenticate" dialog): Nuvra made no model calls and touched nothing
  while they were up, said so once, and carried on after they closed.
- Runaway guards: a model that keeps failing stops after 3 rounds; a model
  that only chats stops after 2.
- Asks before "Send"; saying "no" left it unsent.
- Unit tests: safety rules, plan parsing (JSON, DSML and other tool formats),
  lock and prompt detection, junk and echo filter, speech confidence.

## Not tested (needs your PC)
- A real microphone, speakers and the Vosk speech model. The model download
  site is blocked on the build machine, so live speech recognition was not run.
- Real AI providers and keys (Meta, OpenCode Go, DeepSeek, Gemini, OpenAI and
  others). Only the mock server was used.
- Running on real Windows: the exe, glass transparency, the pointer, UI
  Automation, the Windows voice and lock-screen detection have never been
  started on Windows.
- Cinnamon's own screensaver over D-Bus (the test used a look-alike window).
- Wayland sessions (Mint uses X11 by default, which is what was tested).
- Chrome/Chromium page reading: Chromium needs --force-renderer-accessibility
  to expose buttons; Firefox exposes them by default.
- Dragging the cloud with a real mouse, the global Ctrl+Space hotkey and "your mouse takes over" pausing on a real desktop.
- The "guide me" overlay from the design concepts (arrows and notes drawn on
  your screen) was not built in this version.
