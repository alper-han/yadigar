# Yadigar

A clipboard manager for Wayland and X11, built with Rust and GTK 4. Search your history, preview an item, and copy it again. **By default, only starred items survive a restart.**

<p align="center"><img src="docs/preview.webp" alt="Yadigar tour: preview images and files, search, copy several items together, copy a link without tracking, undo a deletion, name a favorite and pause recording" width="800"></p>

- Search across text, images, links, files and favorites.
- Copy plain text by default, or choose **Copy formatted** to keep HTML when available.
- Copy links without tracking codes, several lines as one, or JSON neatly indented.
- Preview code, images and media, generate QR codes, or copy file paths.
- Use it in 12 languages: English, Türkçe, العربية, বাংলা, Español, Français, हिन्दी, Bahasa Indonesia, Português (Brasil), Русский, اردو and 简体中文.
- Follow your desktop’s language and theme, or choose your own, and set how long to keep history.

## Get started

### 1. Install

Download **one package** from the [latest release](https://github.com/alper-han/yadigar/releases/latest). Choose `x86_64` / `amd64` for Intel or AMD, or `aarch64` / `arm64` for 64-bit ARM. Not sure? Run `uname -m`.

Open a terminal in the folder containing your download and run the command for your system.

| System | Download | Install |
| --- | --- | --- |
| Debian 13, Ubuntu 26.04 | `.deb` | `sudo apt install ./yadigar_*.deb` |
| Fedora 44 or 45 | `.fc44` or `.fc45` RPM matching your version | `sudo dnf install ./yadigar-*.fc*.rpm` |
| openSUSE Tumbleweed | `.tw.` RPM | `sudo zypper install --allow-unsigned-rpm ./yadigar-*.tw.*.rpm` |
| Arch Linux, Arch Linux ARM | `.pkg.tar.zst` | `sudo pacman -U ./yadigar-*.pkg.tar.zst` |

**Prefer a portable app?** Download the `.AppImage` instead. Keep it in a permanent folder and run:

```sh
chmod +x ./yadigar-*.AppImage
./yadigar-*.AppImage show
```

<details>
<summary>Verify your download before installing</summary>

Download `SHA256SUMS` and `SHA256SUMS.sig` from the same release into the folder with your package.

Save the [Ed25519 public key](yadigar.pub) as `yadigar.pub` in the same directory. On first use, confirm its SHA-256 fingerprint with the maintainer through a separate channel. Keep the verified key for future releases.

```sh
openssl pkey -pubin -in yadigar.pub -outform DER | sha256sum
```

Verify the signed manifest and the package before installing:

```sh
openssl pkeyutl -verify -rawin -pubin -inkey yadigar.pub -in SHA256SUMS -sigfile SHA256SUMS.sig
sha256sum --check --strict --ignore-missing SHA256SUMS
```

Check that the signature is valid and **your exact file** is listed as `OK`.

</details>

<details>
<summary>Nix and Home Manager</summary>

To install with Nix, run:

```sh
nix profile add github:alper-han/yadigar
```

For Home Manager, add `inputs.yadigar.url = "github:alper-han/yadigar";` to your flake and pass `inputs` to your Home Manager module:

```nix
{ inputs, ... }: {
  imports = [ inputs.yadigar.homeManagerModules.default ];
  programs.yadigar.enable = true;
  # Optional: never read or write saved favorites.
  programs.yadigar.settings.favorites = "session";
}
```

The module starts Yadigar with your session when systemd user services are enabled. For desktop autostart instead, set `programs.yadigar.autostart = true;`. Don’t add a second startup command.

</details>

### 2. Open Yadigar

Launch **Yadigar** from your app menu or run `yadigar show`. If you started the AppImage above, you’re ready to go.

Copy some text, open Yadigar again and press **Enter** to copy the selected item. Paste it into another app with **Ctrl+V**.

### 3. Set up a shortcut

- Bind **Super+V** to `yadigar toggle` in your desktop’s keyboard settings.
- To start recording at login, add `yadigar daemon` to your startup apps. Systemd is optional.

If you use the AppImage, replace `yadigar` in these commands with the full path to your `.AppImage` file.

## Everyday use

| Action | Shortcut |
| --- | --- |
| Search history | Start typing, words in any order |
| Switch categories | **Tab** |
| Select an item | **Arrow keys** |
| Preview an item | **Space** with an empty search |
| Copy and close | **Enter** |
| Copy one of the first nine items | **Ctrl+1** to **Ctrl+9**; hold **Ctrl** to see the numbers |
| Copy several items together | **Shift+Enter** or **Ctrl+click** on each, then **Enter** |
| Delete an item | **Delete** with an empty search |
| Undo a deletion | **Ctrl+Z** within 10 seconds, before closing the panel |
| Pause or resume recording | **Ctrl+P**, or **Private mode** to pause for a while |
| Change how long to keep history | **Ctrl+R** |

Right-click an item for more actions, such as naming a favorite. **Clear** removes unstarred items without changing the system clipboard.

Some apps take their copy with them when they close. To keep it, choose **Settings → When the source app closes → Keep the last copy**. A clipboard emptied on purpose comes back too.

<details>
<summary>Missing items or previews?</summary>

- Run `yadigar status` to check recording. On some Wayland desktops, including GNOME, background capture may be limited. `focus-only` means Yadigar only sees changes while focused. It then can’t skip the next copy or keep the last one.
- If the panel says **New copies aren’t being saved**, Yadigar lost its clipboard connection and is reconnecting. Items copied in the meantime are not added.
- History holds up to 750 unstarred items or 512 MiB of memory. Temporary favorites have a separate limit of the same size. Items over 32 MiB are skipped. Large texts and uncompressed images (BMP, TIFF) are compressed without loss, in memory and on disk.
- Video frames and audio waveforms require FFmpeg with `fd:` support.

</details>

## Privacy

History stays in memory. By default, starred items are saved locally and **encrypted**, with a key kept by your desktop’s keyring (Secret Service). To keep favorites in memory only, choose **Settings → Favorites → This session only**.

Pause before copying passwords: **Private mode** pauses until you resume, for 5 minutes to an hour, or only for the next copy. In scripts, use `yadigar private on 5m` or `yadigar private next`. Pausing doesn’t erase existing history or stop other clipboard managers. Copies that a password manager marks as secret with `x-kde-passwordManagerHint` are skipped, and the panel tells you. `wl-copy --sensitive` (wl-clipboard 2.3) sets the same mark.

<details>
<summary>What does the encryption protect, and what if I have no keyring?</summary>

| Keyring | Favorites |
| --- | --- |
| Available | Saved with the keyring’s key. |
| None installed | Saved with a key file, `~/.local/state/yadigar/favorites.key`. The Favorites tab says **Basic protection**. |
| Locked, stopped or not answering | Those saved with its key stay hidden, and return when it does. New ones use the key file, and keep it. |

Yadigar never waits for the keyring: history, search and copying work without it. It never opens a keyring’s dialogs either, so one that must ask before storing a key, such as KeePassXC, counts as locked.

- **With a keyring**, copied files, backups and a stolen disk reveal nothing readable. Programs running as you can still ask an unlocked keyring for the key.
- **With basic protection**, the favorite files alone are unreadable. Anyone who can read all your files can also read the key file.
- Other programs running as you can’t read Yadigar’s memory, but an administrator (root) can.
- The systemd service keeps Yadigar’s memory out of swap. Hibernation still writes all memory to disk, so use encrypted swap for that, or if you start Yadigar another way.
- If the key is lost, its favorites can’t be recovered. Yadigar leaves their files in `~/.local/share/yadigar` and never replaces a key they still need. A key deleted while Yadigar is running is put back. To start over, quit Yadigar and delete `vault-keyring` or `vault-local` there.
- Version 0.1.0 saved favorites without encryption. They are neither used nor deleted; remove `favorites` and `favorites.ini` from the same folder.

</details>

<details>
<summary>How do I back up favorites or move them to another computer?</summary>

```sh
yadigar backup favorites.ydb
yadigar restore favorites.ydb
```

Yadigar must be running, and its keyring, if any, unlocked. This doesn’t work with **This session only**. The file is encrypted with a password you choose; **without it, the backup can’t be opened.** Restoring only adds favorites, and an existing file is never overwritten.

</details>

<details>
<summary>What happens to saved favorites in session-only mode?</summary>

Saved favorites stay on disk but are hidden. New favorites are kept in memory until Yadigar quits. Switching back restores saved favorites and turns temporary ones into ordinary history without saving them.

To enforce session-only mode, set `favorites=session` under `[yadigar]` in `~/.config/yadigar/config.ini`.

</details>

## License

[MIT](LICENSE-MIT) or [Apache-2.0](LICENSE-APACHE). Icons and libraries: [NOTICE](NOTICE).
