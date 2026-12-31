# ai5-web

The ai5 engine used for several visual novels from the 90s-2000s, in rust and playable in a browser.

## !!! warning !!!

yo so this is heavily vibecoded. It's all local models (qwen3.8 + qwen4 on strata) on my gaming pc, so the context size sucks and ive had to step in quite a bit and do some parts myself.

My primary goal was for this to exist, as it's very hard for non-tech people to play currently. I do want to learn how ai5 works (the game engine used by yu-no and several other visual novels), and have learned tons while working on this. In general, I dislike the existence of llms and of their coding tools. It's taken most of the fun and community out of open source and LLMs have more-or-less destroyed my passion for tech and coding.

The web ui in this project is intended to be used as a dev tool for my human brain-coded version. I know how things go though, I may never get around to that. At least this version will still exist in that case.

I gave this a GPL2 license, as that's what [ai5-sdl2](https://github.com/nunuhara/ai5-sdl2) uses and I assume there's a good reason for that. I'm not a lawyer, and I've never needed to really care about my code licenses anyways as I'm the only user.

Another thing, due to the context size, you can assume all of these docs are very out of date. like, features are added all the time without being reflected in docs. maybe i could fix that with a skill or something but idrc. this is for normies, normies dont look at github.

/human

![yu-no browser screenshot](/docs/readme-screenshot.png?raw=true)

## Where we're at

**Status:** Game plays, no voice yet. Font rendering still needs work. Needs lots of testing.

## Goals

see [TODO](/TODO.md)

## Licensing

This project is licensed GPL-2.0-only.

## Building

Prerequisites: nix

```sh
nix build .#

## run the dev server (will need your own game files)
nix run .#dev-server
```

## MegaGRRL hardware output (optional)

The "music to MegaGRRL (serial)" toggles (Audio panel + M86 player) route the
YM2608's register writes to a real device (ESP32 + CH340G) over WebSerial
(Chrome/Edge). Each toggle routes only its own panel's music: the game's BGM
goes through the Audio panel's toggle, the M86 player tool's tracks through
the M86 panel's. Both toggles share one serial link (`frontend/hw-link.js`):
whoever is enabled last owns the device, the other stands down — and its
music resumes on the local speakers. ADPCM drum samples cannot cross the
wire, so drums are silent on the device (FM/SSG/rhythm writes go through).

If opening fails with "Failed to open serial port", it's usually one of:

1. Another tab/window of the page still holds the port — close it. (A port can
   only be open once; the two toggles themselves share the link, so they
   can't conflict.)
2. The browser process lacks permission on `/dev/ttyUSB0` (`root:dialout`,
   mode 660). Group membership is snapshotted when your user session starts,
   so adding yourself to `dialout` does not fix already-running processes —
   and a browser launched from the (boot-time) user manager keeps the old
   snapshot even after a desktop re-login. A udev rule sidesteps all of that:

```sh
sudo tee /etc/udev/rules.d/99-megagrrl-serial.rules >/dev/null <<'EOF'
SUBSYSTEM=="tty", ATTRS{idVendor}=="1a86", ATTRS{idProduct}=="7523", MODE="0666"
EOF
sudo udevadm control --reload-rules
sudo udevadm trigger --subsystem-match=tty --action=change
```

Then unplug/replug the device. (Quickest possible test: `sudo chmod 666
/dev/ttyUSB0` — resets on replug.)
