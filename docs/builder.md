# How the launcher calls the builder

Each version folder holds a Longshot builder (`Longshot.exe` or `Longshot.x86_64`). The launcher speaks its command line,
**protocol 2** (Longshot's `docs/dev/reference/build.md`, "Protocol"). Every builder command is made in one place,
`src/game/builder_cli.rs` (`invoke`). No other code adds a builder argument.

## The rule for every command

- **Places in the environment.** `LONGSHOT_CACHE` (the builder files under the cache chosen in Settings),
  `LONGSHOT_STORE` (its `store/`), `LONGSHOT_SHADER_STORE` and `LONGSHOT_BUILDER_EXE` (the launcher, which
  `longshot_version.txt` names). No `--cache`, `--store`, `--work`, `--root`, `--profile-id`, `--no-self-update` or
  `--builder-exe` flag.
- **The profile is a folder**: `--profile <data>/profiles/<id>`. The builder reads and writes its `profile.json`.
- **`--output json`**: the builder shows no window of its own. The launcher reads its events and shows them. The one
  exception is a shortcut's play (below), `--output user`.

| Kind | Command | Used by |
| --- | --- | --- |
| Check | `check --game <file>` | Setup's first screen: the file check |
| Build | `build --profile <dir> --game <file> --language <code> --upscaler <list> [--accept-licenses <vendors>] --prepare-shaders on\|off --jobs N [--streamline on\|off] [--send-build-statistics]` | A new version, a rebuild, an update. The build prepares the shaders itself |
| Play | `play --profile <dir> [--send-build-statistics]`, `--output json` from the window, `--output user` from a shortcut | Every **Play**: Home, Versions, desktop and Steam shortcuts |
| Info | `info --profile <dir>` | The version's protocol and capabilities, its game folder for the profile and whether play finds it current |
| Fetch | `fetch <tag> --out <folder> [--from <folder> ...]` | Installing or updating a version's builder |
| From source | `from-source --self --archive <file> --commit <sha> --out <folder> --name <version>` | A pull request's or main's version, by the builder compiled from that commit |
| Verify | `verify --out <folder>` | Reusing an existing build for a new version |
| Extract RomFS | `extract-romfs --game <file> --out <folder>` | Settings' RomFS export |
| Perf report | `perf-report <game folder> --send` | Sending the previous session's statistics before a play |
| Mod | `mod --profile <dir> <command> ...` | The Mods tab. `LONGSHOT_CACHE` names the mod store's cache |
| Mod packs | `modpack --profile <dir> <command> ...` | The [Mod packs page](mod-packs.md), search, reviews and edits |
| Compatibility | `fits --profile <dir> --modpack <folder> [--versions <tags>] [--version-info <file> ...]` | The version picker for a pack |
| Runtimes import | `runtimes import <zip>` | Versions' **Add files you downloaded**: an upscaler's vendor files into the builder cache (`LONGSHOT_CACHE`) |

A pull request's or main's version gets its builder by `from-source`: the launcher compiles that commit's own builder
first ([pull request builds](pull-requests.md#what-happens-step-by-step)), asks its `info` for protocol 2, and calls
`from-source --self` on it, which makes the version folder of that builder (the one command `invoke` makes for a builder it
built itself). A commit too old for that is refused, saying so. The finished version folder is called with the commands above like any other.

## Pack scope

The launcher keeps two choices separate. The playing pack comes from the current profile's entry in the launcher settings' `modpack` map. The editing pack exists only while the player visits Mods or Saves through a pack. Entering either tab directly selects the parent profile. A scoped `play`, `build`, `info`, `fits` or `mod` command carries the parent in `--profile` and one validated folder name in `--modpack`. The launcher's ordinary profile validation still applies to the parent. The builder resolves the pack, runs the resolver, verifies packages and manages code permissions.

For an install or update the launcher first calls `modpack plan`. Confirmation passes the reviewed hash to the builder with `--sha256`. A second copy uses `--copy`, an update names the exact local folder with `--pack`, and a retained change uses `--keep`. Code approval happens only on a subsequent explicit review for the pack. **Prepare now** runs `build` in that scope. **Play** runs `play` directly so a shortcut cannot drop the pack selection.

Installed versions answer `fits` themselves. When you select a version, the launcher reads the installation ID and tag before taking the pack's edit lock. Under the lock, it saves the selection only if the cached answer is positive for that pack, ID and tag and the builder file is still current. Replacing the builder or rewriting it in place invalidates the answer even if the file size and last-write time stay the same. The library watcher refreshes the choices on the open Versions page.

For available releases the launcher passes the version reports published as `longshot-version.json` to an installed builder. A release without that asset can only be checked against the pack's declared range. Every launch checks the installed builder again.

## A builder picked from disk (Offline)

**Offline**, last in **Add version**'s menu and in the Build page's **Channel** list, installs a release's builder the
player downloaded from [Longshot's releases page](https://git.magicbean.dev/MagicBeanDev/Longshot/releases) themselves
(`longshot-builder-<tag>-linux-x64`, or `-windows-x64.exe`), with no network. Its dialog says where to get one; **Pick
file** opens the system's file picker (`src/game/offline.rs`).

The file is copied into the builder cache (the player's own is left as it is), made executable, and asked for `info`. Its
version is the file's own answer, never its name: a release (`version.tag`, stable or nightly) of protocol 2 for this
system, else it is refused, saying why. It is not checked against the release's signed `SHA256SUMS` (it has none beside
it). The copy then goes into `downloads/<tag>/` with the release record a download writes (its size and SHA-256 as read,
`"offline": true`), unless that release's builder is there already. From there the Build page's preload and the install
take it as they take a prefetched download, and the version is that release's, updated like any other once the
network is back. Choosing Offline in the Channel list and closing its dialog with nothing picked leaves the channel as it
was.

## Old builders

The launcher asks a version's builder for `info` once (remembered until the program changes) and reads its `protocol`.
A builder that says none, or another number, is never called with these flags: Play, a rebuild and the Mods tab stop
with "This version was made for an older launcher. Choose Update on the Versions page to play it.", and the Versions
list shows the version as **Needs an update** once it has been asked. Updating fetches a builder of protocol 2 into the
same folder. A newer protocol asks to update the launcher instead.

## Play

Play is the same command everywhere; only its `--output` differs.

- **From the launcher's window**: `--output json`. The Launch page shows the builder's progress events, with Stop, when
  it rebuilds or prepares shaders. Steam opens the game instead, for a version with a Steam tile, only when `info` says
  nothing needs building first.
- **From a shortcut** (`--play`, what Steam tiles and desktop shortcuts run): the launcher stays out of sight and the
  builder shows its own windows (`--output user`): its progress window for a rebuild and for a shader preparation alone
  (play's `ensure_built` runs both through the builder's progress window; the game's own start-up screen is used only
  with `--output json`), and its message box when the play fails (exit status 120, 121 or 123: the launcher then shows
  no second dialog). On Windows the builder is a windowed program started with no console window.

The version's upscalers are written into the profile's `upscalers` before play (play takes no `--upscaler`), and the
licences the player accepted into its `licenses`, so each version plays with the modules chosen for it.

## Streamline

Frame Generation through NVIDIA Streamline is a choice inside a version's DLSS module, kept in the version's record
beside its modules, not an upscaler. The builder reads it from the profile: `"streamline": true` in `profile.json`
(the key is taken out when off), together with the receipt `licenses.streamline` at Streamline's pin, which only the
launcher writes (`--accept-licenses` never carries it). Only a builder whose `info` lists `streamline` in
`capabilities.builder` is told of it (the capabilities are remembered with the protocol):

- **Build**: `--streamline on|off`, after writing the receipt for `on`. The builder writes the choice into the profile.
- **Play**: play takes no `--streamline`, so the launcher writes the version's choice and the receipt into the profile
  before it, as for the upscalers.

A builder without the capability is told nothing and its profile key is left as it is; the Versions page greys the
choice out and says so.

## An upscaler left out (Add files you downloaded)

A build whose DLSS, FSR 4 or XeSS files couldn't be downloaded (offline, or a network that doesn't reach GitHub) leaves
that upscaler out and says so in its record: `longshot_build.json`'s `left_out` (`["dlss"]`), beside `upscalers`. The
Versions page asks the version it shows (`src/game/runtime_files.rs`), off the window's thread: its builder's `info`
for the profile, `build.left_out`. It asks again when that game folder's record changes, a build ends, Home or Versions
is shown again (a code mod may have moved the profile to another folder), or 30 s after a builder that didn't answer. An upscaler the version
no longer asks for is not offered. It says which upscaler was left out, with the vendor's ZIP to download on any device
(Copy, or open it): the one the version's builder names in `info`'s `build.archives`, at its own pins (only a
`https://github.com/…zip` is taken). The launcher never works a ZIP out itself: a builder that names none (from before
`build.archives`) gets no link, and the text says its build's log names it.

**Add files you downloaded** picks that ZIP and gives it to the version's own builder (the Versions page's own lookup),
`runtimes import <zip>`, with `LONGSHOT_CACHE` read after the pick under the library's lease (the cache can't move
meanwhile; navigation and every Play are off while it runs). The builder checks each file against its pin
and puts it in its cache; its `info` event (`{"files": n, "ready": ["dlss"]}`) or its error is said under the button.
The next play builds the upscaler in with no network (the builder's own check). A builder that says nothing left out (or an
older one) shows nothing.

## Steam tiles

**Settings → Launcher → Steam** adds or removes a shortcut that opens the launcher without starting the game. The launcher shortcut uses the default version’s `longshot_hero.png`. Each game shortcut uses its own build’s banner. Both fall back to the bundled banner if the build has no usable image.

If you add the launcher before building the game, the launcher checks for a generated banner at startup and when you open Settings. It replaces only the bundled banner.

Both banners include the Longshot logo. The launcher puts a transparent PNG in Steam’s logo slot so Steam won’t draw the shortcut title or a second logo over the banner. Custom artwork stays in place.

New game shortcuts use the version tag, such as `Longshot · v4.1.0`. Nightlies use the build number and main builds use the short commit ID. Pull request builds include the revision, as in `Longshot · Pull request #2822 · 7d5f9718`, so different revisions keep separate artwork in Steam. Existing shortcuts keep their names when the game updates because Steam uses the name to identify the shortcut.

Steam keeps artwork when you remove a shortcut. If you install the same release twice, the launcher gives the second copy a numbered name such as `Longshot · v4.1.0 (2)` so the copies keep separate artwork. Adding the same installation again for the same profile reuses its previous name when available.

The launcher assigns an icon only when creating a shortcut. To restore a missing icon from an older release, remove the shortcut and add it again. The launcher keeps existing `.ico` files in Steam’s grid folder.

The launcher writes Steam’s `shortcuts.vdf` itself. Game shortcuts start the launcher with `--play <version> --profile <folder> --launcher-home <folder>`. When the launcher finds an older game shortcut that starts the builder directly, it updates the target and keeps the Steam ID, artwork, controller layout and play time.
