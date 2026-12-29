<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="apps/genez-desktop/assets/brand/signature-white.svg">
    <img alt="Genez" src="apps/genez-desktop/assets/brand/signature-black.svg" width="195">
  </picture>
  <br>
  <strong>Explore without the noise.</strong>
</p>

<p align="center">
  <a href="README.md">Français</a> · <strong>English</strong> ·
  <a href="docs/guide.en.md">Installation and usage</a> ·
  <a href="docs/README.md">Documentation (FR)</a> · <a href="CONTRIBUTING.md">Contribute</a>
</p>

# genez-explorer

**Choose how each tab connects to the web.**

Open your intranet through a VPN and browse public documentation directly in the same window. In Standard mode, each profile keeps separate cookies for each route.

Genez is a Linux browser written in Rust. Its web engine uses **Servo, SpiderMonkey and WebRender**.

**[v2.2.0](CHANGELOG.md)** · Ubuntu 26.04 LTS x86-64 · Wayland or X11 · English and French interface · [GNU GPLv3](LICENSE)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/validation/language/left-dark.png">
  <img src="docs/validation/language/left-light.png" alt="genez-explorer home screen with Work and Personal groups in the left sidebar" width="100%">
</picture>

[Top tabs](docs/validation/language/top-dark.png) · [Context menu](docs/validation/language/menu-dark.png) · [Right sidebar](docs/validation/language/right-light.png) · [Compact view](docs/validation/language/compact-dark.png) · [Settings](docs/validation/language/settings-light.png)

## Download and run

> [!IMPORTANT]
> A persistent desktop **Secret Service** keyring is required. [Back up existing profiles](docs/guide.en.md#backup-and-removal) before first launch. Genez automatically migrates the local installation key to a keyring-bound XGEN v7 envelope.

**Build v2.2.0 from the project sources.** Install the [Ubuntu and Rust prerequisites](docs/guide.en.md#building-from-source). Then clone the repository or select **Code → Download ZIP** on GitHub. If you use the ZIP, open the extracted folder containing `Cargo.toml` and skip the first command block.

```sh
git clone https://github.com/ogensec/genez-explorer.git
cd genez-explorer
```

```sh
python3 scripts/prepare_browser.py
sh scripts/build-browser.sh --clean
./target/debug/genez --diagnostics --json
./target/debug/genez
```

Preparation downloads the dependencies. The build reuses the local cache. The `--clean` option removes intermediate files after installation and keeps the three optimized executables. Check that the diagnostic shows `"protection":"Active"` and `"navigation":true`. See [troubleshooting](docs/guide.en.md#inspection-and-troubleshooting) if navigation is blocked.

The [Ubuntu guide](docs/guide.en.md#ubuntu-package) explains how to install a published `.deb` or [build a package locally](docs/guide.en.md#building-from-source). Official binary qualification and signing are pending.

## First session

Genez starts in French. Open **Profils et paramètres → Affichage → Langue de l’interface** and choose **English**. The [interface language](docs/validation/language/settings-light.png) changes immediately for all profiles. The languages shared with websites stay the same.

In **Profile settings → XGEN v7 encryption**, choose a 15–256 character passphrase or a 6–16 point unlock pattern. Newly protected profiles lock after five minutes of inactivity by default.

1. **Create and open a profile.** Press **Ctrl+L** to enter an address and **Ctrl+T** to open a second tab.
2. **Choose a route** by right-clicking a tab. Use a direct connection, an HTTP CONNECT or SOCKS5 proxy, or a VPN interface already connected in Linux. Changing routes closes the current page.
3. **Organize tabs** in named, color-coded groups. Right-click **+** or the empty title bar area to place tabs at the top, left or right. Groups organize the view. The profile and route determine which tabs share cookies.
4. **Find your bookmarks** on the home page. Save a page with **Ctrl+D**, open a new tab and type its name, address or tag in the central search field. Click the matching card to reopen the site.
5. **Inspect traffic** in the Analyse panel or run `./target/debug/genez-inspect --demo` to inspect a local page offline.

[Shortcuts](docs/guide.en.md#first-session) · [Protection modes](docs/guide.en.md#choose-a-protection-level) · [Backup and migration](docs/guide.en.md#backup-and-removal) · [Command-line captures](docs/guide.en.md#inspection-and-troubleshooting)

> [!WARNING]
> The global reset pattern is optional. If configured, entering it at unlock immediately deletes **all local profiles in this installation** and their keys without confirmation. Back up your data before migrating from XGEN v3 to v7.

## Compatibility

Standard mode supports JavaScript, ES modules, Fetch, WebSockets and Web Workers. WebGL, audio and video depend on the installed drivers and GStreamer codecs. Servo tabs do not expose IndexedDB, WebRTC, WebGPU or DRM/EME playback.

To [make a call](docs/guide.en.md#calls-and-media), enter `https://genspeak.ogen-technologies.com/` in **Standard** mode with a direct connection. If Genez displays **Allow this session**, review the differences before confirming. Join the room in the call window and allow microphone access. For an invitation, click **Open GenSpeak**. On other HTTPS sites, choose **Menu → Calls and media…**.

| Explore further | Resources |
| --- | --- |
| Understand the browser (FR) | [Rust architecture](docs/architecture.md) · [Web engine](docs/engine.md) · [Audio and video](docs/audio.md) |
| Review coverage and limitations (FR) | [Security](docs/security.md) · [Validation](docs/validation.md) · [Performance](docs/performance.md) |
| Get involved | [Contributing and tests](CONTRIBUTING.md) · [Roadmap (FR)](docs/roadmap.md) · [Private security reports](SECURITY.md) |

## License

The original genez-explorer code is distributed under the [GNU General Public License, version 3 only](LICENSE) (`GPL-3.0-only`). [Third-party components](THIRD_PARTY.md) retain their respective licenses. Run `./target/debug/genez --license` to read the full text offline.
