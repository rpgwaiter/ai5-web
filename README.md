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

See [Milestones](#milestones) for the M1–M4 targets.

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
