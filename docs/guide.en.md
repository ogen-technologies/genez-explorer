# Using genez-explorer

[English overview](../README.en.md) · [Guide en français](guide.md)

This release targets Ubuntu 26.04 LTS on x86-64 with OpenGL and Wayland or X11. The interface is available in English and French. Run the application as your regular user. Start with the source instructions below or jump to [Ubuntu package](#ubuntu-package) if you have a package.

> [!IMPORTANT]
> Use a graphical session with a persistent [Secret Service keyring](https://manpages.ubuntu.com/manpages/noble/man1/secret-tool.1.html), such as GNOME Keyring. The Ubuntu package depends on `libsecret-tools`. [Back up earlier installations](#backup-and-removal) before the automatic key migration at first access.

## Building from source

Install [Rust using rustup](https://rustup.rs/) and reopen your terminal. The repository requests Rust 1.99.1. Use Python 3.11 or later. Allow several GiB for the build and caches. The first preparation needs network access. The [Servo Linux guide](https://book.servo.org/building/linux.html) provides background on the native dependencies.

```sh
sudo apt update
sudo apt install build-essential ca-certificates curl git python3 cmake pkg-config patch \
  clang-21 libclang-21-dev libfontconfig-dev libfreetype-dev libegl-dev libgl-dev \
  libosmesa6-dev libx11-dev libxi-dev libxrandr-dev libxcursor-dev libxkbcommon-dev \
  libwayland-dev libgstreamer1.0-dev libgstreamer-plugins-base1.0-dev \
  gstreamer1.0-plugins-base gstreamer1.0-plugins-good ffmpeg dpkg-dev fontconfig libsecret-tools gnome-keyring \
  python3-pyqt6.qtwebengine libqt6positioning6-plugins geoclue-2.0
```

If using Git, clone the source tree.

```sh
git clone https://github.com/ogensec/genez-explorer.git
cd genez-explorer
```

Alternatively, extract the ZIP from **Code → Download ZIP** and open the directory containing `Cargo.toml`, skipping the last two commands. To rebuild a specific published version, select its tag on GitHub first.

```sh
rustc --version
python3 scripts/prepare_browser.py
sh scripts/build-browser.sh --clean
./target/debug/genez --diagnostics --json
./target/debug/genez
```

Preparation downloads the three locked Cargo graphs and checks the SpiderMonkey archive against its SHA-256. It also checks the modified GStreamer sources and builds the MSE library. You can repeat this check with `python3 scripts/prepare_browser.py --offline`. The build itself uses cached inputs. Its historical `debug/` launch path contains optimized production executables. Keep the `.tooling/` and `target/` directories with the source tree.

The `--clean` flag clears intermediate build files and managed test caches. Omit it for incremental development. Only clean when no other build is running. To read the [GPLv3](../LICENSE) locally, run `./target/debug/genez --license` or `./target/debug/genez-inspect --license`.

To install your own unsigned build, run the following commands at the project root. The installer selects the version from `Cargo.toml`. It checks the SHA-256 checksum, package name, version and architecture on a temporary copy in `/tmp`. This lets `_apt` read the package without access to your home directory. The installer removes the copy when APT finishes, including on failure. Only APT requires administrator privileges.

```sh
python3 -B scripts/package_deb.py &&
sh scripts/install-ubuntu.sh &&
genez-explorer --version &&
python3 -B scripts/candidate.py --compare-installed
```

The final command compares the three installed programs and the current sources with the last local build. All four checks should return `true`. Builds with the same version number may contain different code.

For version 2.2.0, check that `genez-explorer --worker-contract` prints `GZ/3/6/production`. Policy 6 stops the associated engines if the browser exits unexpectedly. If you still see policy 5, close Genez and reinstall the updated package with `sh scripts/install-ubuntu.sh`. Existing processes keep the policy they started with.

For an additional desktop shortcut, use `sh scripts/install-ubuntu.sh --desktop` in the last step. The script uses `xdg-user-dir` to locate your desktop and keeps existing shortcuts. On desktops that support icons, right-click the shortcut and choose **Allow Launching** if prompted. You can move this personal shortcut to the trash after uninstalling the package.

After installation, open **Genez Explorer** from the applications menu or run `genez-explorer` without `sudo` in your desktop session. APT does not start the browser automatically.

## Ubuntu package

On [GitHub Releases](https://github.com/ogensec/genez-explorer/releases), look for the matching `.deb` and `.deb.sha256` assets. If only source archives are available, follow [Building from source](#building-from-source). Download both files into one directory and run the commands below there. Confirm the origin of the files before installation. The checksum detects a mismatch with the downloaded checksum file. Official release signing is pending.

```sh
sha256sum --check genez-explorer_2.2.0_amd64.deb.sha256 &&
  sudo apt install ./genez-explorer_2.2.0_amd64.deb
genez-explorer --version
genez-explorer --license
genez-explorer --diagnostics --json
genez-explorer
```

Search for **Genez Explorer** in the applications menu. Right-click its icon to pin it to the Ubuntu dock. The shorter command `genez` remains available. Check that the diagnostic reports `production: true`, `navigation: true` and `protection: "Active"`.

If APT reports `couldn't be accessed by user '_apt'`, the notice refers to reading the local `.deb` file. Run `dpkg-query -W -f='${Status}\n' genez-explorer`. If it prints `install ok installed`, start `genez-explorer` in your desktop session. Keep your home directory permissions unchanged.

## First session

### Switch to English

Genez starts in French. Click the profile icon and open **Profils et paramètres → Affichage → Langue de l’interface → English**. In the launcher, open **Paramètres du profil** and expand **Affichage**. To switch back, choose **Profiles and settings → Display → [Interface language](validation/language/settings-light.png) → Français**.

The change takes effect immediately and is saved for all profiles. **Apply** controls colors. Your open tabs, bookmarks and the languages shared with websites stay the same. A call window already in use keeps its current language until you close it.

### Create and use a profile

1. Create a profile and open **Profile settings → XGEN v7 encryption**. Select **Set a passphrase** and type the same 15–256 character passphrase twice. Use several unpredictable words. Spaces and case matter. Pasting from a password manager is supported. Alternatively select **Set a pattern** and repeat a 6–16 point pattern. Changing methods replaces the previous one. After unlocking, select **Start** to start browsing.
2. Use **Ctrl+L** for the address bar, **Ctrl+T** for a new tab and **Ctrl+W** to close the active tab. **Ctrl+Shift+T** reopens a recently closed tab when available. Use **Ctrl+Tab** to switch tabs.
3. Right-click a tab to set a route or add it to a group. Connect your VPN in Linux before selecting its interface. Changing a route closes the page, so save any form data first. Standard profiles share cookies across tabs on the same route.
   - Right-click **+**, the free space in the title bar or the space below the side tabs to move tabs to the top, left or right. Genez remembers the position for this profile.
   - With a tab, group or **+** focused, press **Shift+F10** to open its [context menu](validation/language/menu-dark.png). Use **↑**, **↓**, **Home** or **End** to move, **Enter** or **Space** to select and **Esc** to dismiss.
4. Use **Ctrl+F** to search, **Ctrl+D** to bookmark, **Ctrl+H** for **History** and **Ctrl+J** for downloads. Turning off history closes the profile’s tabs and clears saved navigation and recovery data. Manage cookies and bookmarks separately.
5. In **Bookmarks**, the pencil edits the name, URL and tags. Separate up to eight tags with commas. Combine a tag filter with a search by name, address or tag. The house moves a bookmark to the front. Icons come from visited sites. Opening bookmarks never fetches missing icons.

   The [home page](validation/language/left-light.png) shows your first eight bookmarks. Type part of a name, URL or tag in the central field to search all your bookmarks locally. Click a matching card to open it, or choose **View all** to open the library. Press **Esc** in the field to clear it. **Enter** or the arrow opens the typed address or runs a web search. The shortcuts below the cards open history, downloads and privacy settings.

6. On Linux, the title bar shows resource usage for Genez and its subprocesses when space allows. The **chip** shows CPU usage as a percentage of total system capacity. The **memory module** shows RAM in MiB or GiB. Hover for details. Samples are three seconds apart. A dash means a reading is unavailable. CPU usage requires two samples.
7. When the zoom level differs from 100%, click the percentage in the address bar to reset it. **Ctrl+0** also works when space is limited.

> [!WARNING]
Newly protected profiles lock after five idle minutes, including time spent in the launcher and Linux suspend. Change **Lock after inactivity** to a different interval or **Off**. Previously protected profiles keep their saved interval, including zero. The shortest enabled interval closes the window’s pages and locks all its protected profiles.

Genez clears unfinished credentials after five idle minutes, even with profile locking disabled. A failed attempt delays the next try by 1 to 32 seconds. Unlocking a profile and verifying its credential for a global reset share this delay within the running instance.

> The optional **Global reset pattern** is a destructive reset pattern. Configuration requires each protected profile’s credential. Releasing this gesture on an unlock grid immediately removes all local profiles and their keys without confirmation. Passphrase fields cannot trigger a reset. Disable the reset before replacing the last unlock pattern with a passphrase. Downloads, exports and external backups remain.

### Mouse and keyboard shortcuts

| Action | Linux shortcut |
| --- | --- |
| Back or forward | Back or Forward mouse button, `Alt+←` or `Alt+→` |
| Select the address bar | `Ctrl+L`, `Alt+D`, `F6`, `Ctrl+K` or `Ctrl+E` |
| Show the home tab | `Alt+Home` |
| Open, close or reopen a tab | `Ctrl+T`, `Ctrl+W` or `Ctrl+F4`, `Ctrl+Shift+T` |
| Close a specific tab | Middle-click the tab |
| Next or previous tab | `Ctrl+Tab` or `Ctrl+Shift+Tab`, also `Ctrl+Page Down` or `Ctrl+Page Up` |
| Select by position | `Ctrl+1` through `Ctrl+8`, `Ctrl+9` for the last tab |
| Move the active tab | `Ctrl+Shift+Page Up` or `Ctrl+Shift+Page Down` |
| Open a link in the background | Middle-click or `Ctrl+click` |
| Open a link in the foreground | `Ctrl+Shift+click` or `Shift+middle-click` |
| Reload or stop | `Ctrl+R` or `F5` to reload, `Esc` to stop |
| Find in page | `Ctrl+F` or `F3`. Press `Esc` to close |
| Next match | `F3`, `Ctrl+G` or `Enter` in the search field |
| Previous match | `Shift+F3`, `Ctrl+Shift+G` or `Shift+Enter` in the search field |
| Page zoom | `Ctrl+wheel` over the page, `Ctrl++` or `Ctrl+-`. `Ctrl+0` resets to 100% |
| Scroll horizontally | `Shift+wheel` on a wide page |
| Toggle the last panel or full screen | `Ctrl+Shift+B` or `F11` |

The side buttons follow the active tab’s history. They remain inactive while you drag a tab or use a panel or dialog. Page zoom ranges from 50% to 300% and leaves the browser controls at their usual size.

### Close Genez

When you close the browser, the [save screen](validation/language/saving-en-light.png) hides the page. Genez exits automatically once the save is confirmed. If [saving fails](validation/language/retry-en.png), choose **Retry** or **Return to browser**. You can also press **Esc** to return.

## Background tabs

After five minutes in the background, Genez can release the rendering caches
of an idle Servo tab. Under memory pressure it can do so after one minute.
Loading, transfers, open WebSockets, media players and sustained CPU work
can delay this step. Returning to the tab resets the timer.

The page keeps its scroll position, forms and history. Rebuilding textures
may take extra work on the first frame. The tab stays open and uses a live
page slot until you close it. Genez saves no page snapshot to disk. Dedicated
call windows run separately.

## Set up your workspace

| Task | Features |
|---|---|
| Organize up to 24 tabs | Place tabs at the top, left or right. Drag tabs or entire groups. Name, color and collapse groups. |
| Give the page more room | Collapse the sidebar to icons. Tools move to the top when tabs are vertical. Panels open over the current page. |
| Find a page again | Local suggestions, per-profile bookmarks, in-page search, zoom, recently closed tabs and on-demand session restore. |
| Download files | Run up to two transfers at once, each up to 1 GiB. Transfers use the tab’s network route without sending its cookies. |
| Run real-time applications | Standard mode supports JavaScript, ES modules, Fetch/XHR, forms, `ws://` and `wss://` WebSockets, Web Workers and binary messages. |
| Play media and render graphics | Driver-dependent WebGL 1/2, plus audio, video, Web Audio and Media Source Extensions with compatible GStreamer libraries and codecs. |
| Customize the interface | English or French, light and dark themes, editable color palette, reduced motion and a performance mode. |

## Calls and media

1. Use **Standard** mode and a **direct** connection. Enter `https://genspeak.ogen-technologies.com/` in the address bar. The call window opens automatically if your settings are compatible. For an invitation or a restored tab, verify the address and click **Open GenSpeak**. If Genez displays **Allow this session**, review the differences before confirming. Your choice applies to this window only. **Browse without calls** keeps the page in Servo.
2. Enter the room name and your nickname in the call window. Keep the original tab open. When you paste an invitation to the form, the address bar returns to the public address. Look for **private invitation**. The temporary Qt WebEngine window receives the full link after you confirm. It has separate cookies and temporary storage.
3. Check the origin before granting microphone access. This also allows the page to play audio without another click when someone joins later. Check the protection level shown by GenSpeak. Camera, screen sharing with source selection, location and notifications require consent. The site may request both microphone and camera together. Ubuntu may also ask for permission.
4. Choose **Disconnect and close** to stop access and clear the session. Closing the source tab, loading another document in it, locking the profile or clearing session data also ends the session.

**If Standard is already selected**, keep your profile. The call window uses your language preferences and custom user agent. If the profile blocks JavaScript, cookies or Web Storage, Genez asks for permission to use them temporarily in the GenSpeak window. Custom platform or processor settings and DNT or GPC also require confirmation. Privacy signals are sent in HTTP headers. JavaScript may report different values.

If Genez reports a site restriction, select **Site privacy** to review it. The tab context menu shows the network route when one is configured. A direct connection can reveal your network address. Genez never switches routes automatically.

For another HTTPS site, wait for the page to load, choose **Menu → Calls and media…**, verify the origin and select **Open**.

If peers on the same local network cannot connect, consider **Local WebRTC** before joining. Confirming reloads the page and may expose local addresses to the site or peers. Close the window to reset this permission.

Notifications appear inside the open window. Location depends on GeoClue, system permissions and available hardware. Cross-origin sign-in, pop-ups and persistent logins may fail. Protected profiles, tab proxies, VPN routes and site restrictions prevent launch. Keep Ubuntu’s Qt WebEngine packages updated.

### Microphone and permissions

Select **Permissions** in the call window. **Manage permissions** in the GenSpeak tab or Genez menu opens the same panel without granting access.

- **Before a call**, select **Test microphone · 5 s** and speak. Genez checks the default input locally for up to five seconds and stops when it detects a signal. The site gets no permission from this test. Select **Hide permissions** to return to the form.
- **If the microphone is muted or the volume is low**, go to **Settings → Sound → Input** in Ubuntu. Select the right microphone, check mute and input volume, then select **Refresh** in Genez. The percentage shows the default system input setting. It does not measure your voice. The site may use another input.
- **To talk**, join the room in GenSpeak. On a small screen, scroll the form until the navigation bar clears the join button. Bring the call window to the foreground, check the origin and select **Allow on this page**. Check the mute control inside the room as well.
- **After a denial, block or timeout**, select **Ask again** for the device and retry the action on the site. Genez waits for the site to make another request.
- **Block** applies to that device until you close the window or select **Ask again**. A grant can be used repeatedly on the same document. **Revoke and reload** and **Block and reload** stop all streams and disconnect the call. Rejoin to resume. Reloading requires fresh consent.

A combined request fails if either device is blocked. If the attempt also interrupts an open microphone, select **Ask again** for the microphone and reactivate it on the site. An access indicator reports grants. It cannot confirm capture or reception by another participant.

## Choose a protection level

| Mode | Behavior |
|---|---|
| **Standard** (default) | Native Servo networking, JavaScript, profile-controlled cookies and temporary per-tab Web Storage for interactive sites. |
| **Balanced** | Interactive sites with domain blocking and optional HTTPS-only browsing. Defaults to session cookies, temporary Web Storage, DNT and GPC. |
| **Filtered reading** | Previous Balanced mode in Servo. Genez filters network reads and blocks page cookies, POST, WebSockets, frames and media. |
| **Strict** | Requires HTTPS, blocks third-party hosts and limits JavaScript reads to the same origin. |
| **Locked down** | Local content only, with networking and JavaScript disabled. |

Existing Balanced profiles keep their previous permissions under **Filtered reading**. To enable interactive sites in Servo, select **Balanced** in Security and privacy, save and restart. Switching from persistent to session cookies removes the profile’s saved cookies from disk. Standard pauses domain blocking and preserves the list for later use.

**XGEN v7** encrypts and authenticates local data including bookmarks, saved sessions, persistent cookies and proxy credentials. The desktop keyring protects the installation key. The optional profile passphrase or pattern separately protects the profile key. [Storage, migration and backups (FR)](implementation/xgen-local-storage.md)

## Inspection and troubleshooting

With the package installed, try `genez-inspect --demo`, `genez-inspect --servo --size 1360x820 --wait-ms 4000 --render-png demo.png --demo` or `genez-inspect --servo https://example.com/`. For a source build, use `./target/debug/genez-inspect`.

- **Build stopped** — Check free space and retry with `GENEZ_BUILD_JOBS=1 sh scripts/build-browser.sh`. Enable Ubuntu Universe for OSMesa. Move any archive that fails verification aside and rerun preparation.
- **Keyring unavailable** — Unlock the desktop keyring, check `libsecret-tools` and the session’s Secret Service provider, then click **Retry**. If the item is missing, restore the matching keyring. Keep the vault files intact.
- **XGEN catalog missing** — Close Genez, keep a copy of the remaining files and restore the complete backup with its matching keyring. Keep `vault.info` and `vault.key` intact.
- **Navigation suspended** — Record `failed_role` and `error_kind`. Check the matching Servo installation, Unix sockets, Landlock ABI 6 and seccomp. Keep confinement enabled. See [Linux checks (FR)](implementation/qualification.md#démarrer-et-vérifier-le-candidat).
- **Servo stops when a page opens on a dual-GPU computer** — Close Genez and run `GENEZ_AUTO_OFFLOAD=0 genez-explorer` to keep the system GPU for this session. Automatic selection checks both shared images and WebGL on a local page.
- **Graphics issues** — Try `GENEZ_SERVO_RENDERER=software genez-explorer` with OSMesa installed. Media support depends on GStreamer plugins. WebSocket applications require Standard mode.
- **Reporting** — Include your version, operating system, reproduction steps and expected behavior. Redact URLs, identifiers, private paths and profile data. [Report security issues privately](../SECURITY.md).

## Backup and removal

Close all instances and keep an encrypted backup **before the first launch**. Legacy installations can contain a raw key in `vault.key`. Genez automatically migrates it on first access. Earlier builds cannot read the new key slot.

Back up the complete `$XDG_DATA_HOME/genez` directory and `$XDG_CONFIG_HOME/genez/appearance.xgen` if present. Defaults are `~/.local/share/genez` and `~/.config/genez/appearance.xgen`. **Also back up the system keyring containing the Genez Explorer item** using the provider’s procedure. Keep its unlock credentials separately. Restore all parts together with their private permissions and verify recovery in an isolated environment before removing the source. Genez files alone are insufficient. Each protected profile also requires its own passphrase or pattern. Lost keys and forgotten profile secrets cannot be recovered by Genez.

To upgrade, verify and install the new package after closing the browser. There is no automatic project update channel. Use `sudo apt remove genez-explorer` to uninstall the package while retaining profiles and downloads.
