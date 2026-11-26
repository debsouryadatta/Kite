---
name: mac-apps
description: Open apps, files and links on this Mac, use an app's own AppleScript, run the user's Shortcuts, and hand GUI-only steps to mac_step. Covers Things and other scriptable apps.
---
# Mac apps

Order of preference for getting something done on this Mac:
1. Files and the shell.
2. The app's own scripting: AppleScript via `osascript`, a URL scheme, or `shortcuts run`.
3. `mac_step`: a card asking Kite to do one on-screen step while the user watches.

Never script clicks or keystrokes with System Events, `cliclick` or similar. Never change
System Settings, security or privacy options.

## Open things (no approval needed for opening)
```sh
open -a "TextEdit"                       # launch or bring to front
open -a "Preview" "$PWD/Report.pdf"      # open a file with an app
open "https://example.com"               # default browser
open -R "$PWD/Report.pdf"                # reveal in Finder
open -Ra "Things3" && echo installed     # is an app installed?
```
- What's running: `osascript -e 'tell application "System Events" to get name of every process whose background only is false'`
- Selected Finder items: `osascript -e 'tell application "Finder" to get POSIX path of (selection as alias list)'`
- A notification: `osascript -e 'display notification "Report saved" with title "Kite"'`
  (or use Kite's `notify` tool when it exists).

## AppleScript basics
- Check the app is scriptable: `sdef "/Applications/App.app" | head` prints its dictionary;
  no output means it isn't. Read the dictionary for the exact terms.
- Pass user text with `on run argv` so quotes can't break the script:
  ```sh
  osascript - "some text" <<'EOF'
  on run argv
  	return item 1 of argv
  end run
  EOF
  ```
- The first call to each app triggers the macOS "allow Kite to control …" prompt. If the
  user says no, explain System Settings → Privacy & Security → Automation and stop.
- Errors `-1743` (not authorised) and `-600` (app not running) are common; report them in
  plain words.
- Ask with `ask_user` before anything that sends, deletes, buys or changes the user's data.

## Shortcuts
```sh
shortcuts list
shortcuts run "Shortcut Name"
shortcuts run "Shortcut Name" -i "$PWD/input.txt" -o "$PWD/output.txt"
```
Shortcuts can do anything (send messages, change settings). Read its name and ask the user
before running one you haven't run for them before.

## Things 3
Things has a URL scheme; adding a to-do is low risk:
```sh
open "things:///add?title=Call%20the%20dentist&when=tomorrow&notes=Ask%20about%20Tuesday"
```
Percent-encode every value. Reading lists works through its AppleScript dictionary
(`sdef /Applications/Things3.app`); completing or deleting items needs a yes.

## When there's no API (or the user declined the script)
Use `mac_step` with one concrete step ("Click Export in the File menu") and why. Wait for the
result before the next step. Never put passwords or card numbers in a step.
- If the user declined an `osascript` command and the step can be done on screen, offer it once
  as a `mac_step` before giving up (they may prefer to watch Kite do it).
- When the user asks for on-screen steps, use `mac_step`: Kite clicks and types with their yes.
- The result says what Kite did and gives a screenshot path: look at it (view_image) to check.

## Check before you say done
Confirm the effect where you can (the file exists, the app reports the new item, the
Shortcut's output file has content). Say plainly if you could only open something and the
user needs to finish it.
