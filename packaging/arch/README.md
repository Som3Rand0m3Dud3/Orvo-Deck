# Orvo Studio on Arch / CachyOS

CI builds `orvo-studio-<version>-1-x86_64.pkg.tar.zst` for every test version; the update button in
Orvo Studio installs it through pacman (your desktop asks for your password once).

First install by hand, from a release's `.pkg.tar.zst`:

```
sudo pacman -U orvo-studio-0.9.7-1-x86_64.pkg.tar.zst
```

Or from a `.deb` with this folder's PKGBUILD (put the `.deb` next to it, set `pkgver`):

```
makepkg -si
```

Unplug the pad and plug it back in once after the first install, so the udev rule lets Orvo Studio open it.

What Linux uses:

- The pad: USB serial, opened by the logged-in user through `60-orvo-m1.rules` (no `uucp` group needed).
  Firmware updates mount the pad's update drive through udisks.
- Volume sliders (master, app, mic): `pactl` from pipewire-pulse.
- Soundboard virtual mic: Orvo makes "Orvo Virtual Mic" in PipeWire (pick it in Discord, OBS or a game).
  Its feed shows up as an output called "Orvo Virtual Mic input (Orvo Studio)": don't choose that one as speakers.
- PC audio into the virtual mic: the chosen apps are linked into "Orvo PC audio (Orvo Studio)" with `pw-link`;
  you keep hearing them as before.
