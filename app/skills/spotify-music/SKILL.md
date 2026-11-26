---
name: spotify-music
description: Control Spotify or Apple Music on this Mac with osascript - play, pause, skip, volume, what's playing, and playing a specific song.
---
# Spotify and Apple Music

Use for "play…", "pause", "next song", "what's playing", "turn it down". Playback is
harmless and reversible, so no approval is needed, but never buy, subscribe, or change
account or library settings.

## Which app
```sh
open -Ra "Spotify" && echo spotify-installed
osascript -e 'application "Spotify" is running'   # only if installed
osascript -e 'application "Music" is running'
```
Prefer the app the user named, then the one already playing, then Spotify if installed, else
Music. The first `osascript` call asks the user to allow Kite to control that app.

## Apple Music
```sh
osascript -e 'tell application "Music" to get player state'
osascript -e 'tell application "Music" to get {name, artist, album} of current track'
osascript -e 'tell application "Music" to playpause'
osascript -e 'tell application "Music" to next track'
osascript -e 'tell application "Music" to previous track'
osascript -e 'tell application "Music" to set sound volume to 40'
```
Play something from the library:
```sh
osascript - "Clair de Lune" <<'EOF'
on run argv
	tell application "Music"
		set found to search playlist "Library" for (item 1 of argv) only songs
		if found is {} then return "no match"
		play item 1 of found
		return name of current track
	end tell
end run
EOF
```
- `search` only covers the user's library. Songs that aren't in it can't be started from
  AppleScript; open the search page instead
  (`open "https://music.apple.com/search?term=clair%20de%20lune"`) and say the user needs to
  press play.
- Playlists: `play playlist "Name"`. `current track` errors when nothing is playing; check
  `player state` first.

## Spotify
Spotify's AppleScript has no search. To play a specific song:
1. Find the track's Spotify link with web search (`open.spotify.com/track/<ID>`).
2. Play it by URI:
   ```sh
   osascript -e 'tell application "Spotify" to play track "spotify:track:<ID>"'
   ```
   Albums and playlists work the same way (`spotify:album:<ID>`, `spotify:playlist:<ID>`).
Controls:
```sh
osascript -e 'tell application "Spotify" to playpause'
osascript -e 'tell application "Spotify" to next track'
osascript -e 'tell application "Spotify" to previous track'
osascript -e 'tell application "Spotify" to set sound volume to 40'
osascript -e 'tell application "Spotify" to get player state'
osascript -e 'tell application "Spotify" to get {name, artist, album} of current track'
```
- `sound volume` is 0–100. `shuffling` and `repeating` are true/false properties.
- If a URI doesn't start, `open "spotify:track:<ID>"` opens it in the app as a fallback.

## Check before you say done
Wait about two seconds, then read `player state` and the current track. Say what is playing
("Playing Clair de Lune by Debussy in Music"). If the state isn't `playing`, say so plainly
instead of claiming success.
