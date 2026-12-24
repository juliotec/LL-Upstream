# Profiles and saves

Open **Saves** to see the files in the active profile. Select a file to see its location, save time, thumbnail and adventure progress. **Continue from here** tells Longshot which file to open. **+ New save** selects an unused slot for this profile and returns to Home. Press **Play Longshot** when you’re ready to open the game’s file list and start a new adventure. You can also choose an existing save before pressing Play.

A save's details (its **Progress**, or a click on its name) read the slot's local caption. When the caption provides them, the launcher shows the thumbnail, area, hearts, medallions and spiritual stones. A save with a missing or unrecognized caption still appears by slot number and file modification time. The launcher never uploads a save, its thumbnail, or information read from the save.

## Saves in a mod pack

The **Saves** tab always opens your profile's own saves. To manage a pack's saves, open **Mod packs → Installed**, select its name and choose **Saves**. Check the name in the header before importing or deleting a slot. On Home the save picker follows your selected pack. A pack and the surrounding profile can both have a slot 01 without sharing any progress.

Use **Duplicate → Include saves** for a second copy of the pack with its saves. Copying a slot between a profile and a pack is unavailable. The [mod packs guide](mod-packs.md) explains backups, settings, updates and removal.

## Progress

A save's progress (**Progress** beside its **Play** on **Saves**, **See progress** under **Continue from here**, or a click on its name) shows with its details, refreshed each time the game saves. It lists the story, side quests, chests, Gold Skulltulas, Pieces of Heart and the other rewards area by area: the next story lines first, then the area where Link is, then the areas with something feasible, then the rest in story order. Each line shows its name and one line of text (what is missing when it is not feasible yet, what it gives, how to do it) that a click opens in full. **Possible** lists what the save allows now, **Remaining** what is not done, whatever its chapter, as the game's **Left** (a line behind a magic bean not yet planted waits for it: the bean's own line shows meanwhile), **All** the whole game. The story shows its next two lines on **Possible** and **Remaining**, all of it on **All**. The side panel picks one area, or **Follow** keeps the list on the area Link is in.

The list, its names and each line's state come from the game itself: the active version's builder reads the slot with Longshot's own Progress catalogue (`mod save-progress`), the one the game uses, so the page and the game agree. The launcher keeps no copy of it. A version whose game is older than that catalogue says so instead of a list; update it on **Versions**, or choose a newer one.

**Edit** is off each time a save is opened. With it on, a click on a feasible line marks it done in the save, with what the game gives for it: the reward or content, and the steps that follow. The game's builder writes it (`mod save-progress-mark`). There is no going back, so the save is first copied to the profile's `saves/progress-backups/`, never over an earlier copy, then replaced through a temporary file. Editing needs the game closed: the builder holds the profile's save lock for the write, the one a play holds while the game runs, so the edit is refused while the game plays and no play, import or copy starts in the middle of it. It is also refused while the game has a save of its own to finish (its journal in `saves/save-work/`): start the game once and quit it first.

## Moving from the stable launcher

Launcher preferences start fresh after upgrading from 1.3.x, except what would only make the player repeat setup: the launcher language, the game language and a custom build-files folder are reused when the previous launcher had them set. The update channel, active profile and every consent are chosen here. Choose a cache drive in **Settings → Game** before your first build if the previous launcher used one. The save editor and its binary-editing contract tests were retired. A save's details show its progress and can mark a feasible line done, with what the game gives for it (see Progress above). Hookshot game settings must be configured in Longshot.

Before the first build, the launcher also reuses the game file the previous launcher had selected: when that `.nup`, `.nx` or dump folder is still where it was, it becomes this launcher's source automatically, with no picker, and the build wizard opens with it already chosen. The previous launcher's `settings.json` is only read; nothing is copied or moved. If the file is gone, the wizard asks for it as usual.

On the first upgrade from stable, the launcher copies the shared save and its pending writes into the default profile. Existing adventures stay intact. If the default profile already has different saves, the launcher creates a separate **Stable saves** profile. Windows installations with saves still inside individual game folders can produce additional profiles. The original files stay available to stable, and later launches keep the progress you make in each launcher. **Saves → Import** also lists detected stable save slots.

The launcher also imports loose mods from stable’s shared user folder and detected game folders. It preserves their load order and enabled settings. Versions with different mod sets can have separate profiles. Legacy cheat files are retained, but the current mod format cannot run those cheats. Mods that need code permissions still require your approval.

To return to the published stable launcher, open **Settings → Launcher**, select **Stable**, then choose **Install and restart** when the stable release appears. **Later** keeps the current launcher running. Stable opens its original saves and mods. Progress and mod changes made in a nightly profile stay in that profile for the next time you use nightly.

If stable has old builds or caches that can be removed, **Settings → Storage → Previous launcher** lists the generated files by type and folder. Choose **Clean up** beside a row to review that folder and file type immediately. Confirm to see removal progress. The banner at the bottom of Versions appears when this scan finds files to clean up. **Clean all** reviews all eligible categories. Extracted RomFS and ExeFS copies qualify when the old builder recorded their source and the matching original package is available. Both launchers keep their saves, mods and original game files. The renderer’s shared shader store stays under **Shader caches** because standalone games can use it too. A stable build you clean up may need rebuilding when you return. The list also covers stable's build tools (`toolchains/`), its make_game.py work folders (`sa`, `lift-store`, `exefs`, `probe`) and the upscaler SDKs it downloaded beside them.

Stable's builds folder setting is not carried over: profiles and versions go to the default data folder, which **Data and cache folders** in **Settings → Game** can move. Stable's shortcuts open the launcher until a version is built.

## Switch or manage profiles

The profile switcher is in the header. Open **Manage** to create, duplicate, recolour or delete a profile. Use the edit button next to the selected profile’s name to rename it. **Switch to** opens Home with that profile’s settings and saves. Each profile keeps its game options, mods and saves. Installed versions are shared across profiles. Deleting a profile first backs up its complete directory and checks the copy. After deletion, choose among the remaining profiles, or continue with the only one left. If there are no profiles left, choose **Create profile** to start again.

The Rust launcher reads current profile directories in place. A fresh launcher creates a default profile. When there are multiple profiles, it asks who is playing each time it starts. Detached saves from another installation can be brought in through **Import**.

| Location inside the launcher data directory | Contents |
| --- | --- |
| `profiles/<id>/profile.json` | Profile name, colour, selected game source, version preference, `start_slot`, mods and other builder settings |
| `profiles/<id>/settings/settings.toml` (`settings.ini` for older games) | Per-profile game options |
| `profiles/<id>/saves/save/<user-id>/` | Slot directories, `account.sav` and `option.sav` |
| `profiles/<id>/mods/` | Manual mods for this profile |
| `profiles/<id>/modpacks/<folder>/saves/` | Saves and per-save mod data owned by this pack |
| `profiles/<id>/modpacks/<folder>/modpack.json` | Pack name, release, version, prepared build, save selection and slot labels |

The default profile ID is `default`. Additional IDs use `p-` followed by eight hexadecimal digits. The game user ID is `5a3c9e1f0b7d24680000000000000001`. Each `slot_NN` contains `progress.sav` and can contain `caption.sav`. The edit button beside a save title gives the slot a display name in the profile’s `save_names` map. Clearing the name restores its recorded location, or “Saved game” if the caption has no location. These labels stay in the launcher profile and follow explicit copies and moves between profiles. **Open save folder** opens the current profile's `saves/save/<user-id>/`: copy your own `slot_NN` folders into it, with the game closed. Slots anywhere else, such as one folder higher in `saves/save/`, are not played or listed. A profile with no saves yet has no such folder: the button says so, and **Import** or a first save in the game makes it. (The launcher does not make it empty: saves from an older installation are brought in only while `saves/save/` has nothing in it.) Profile edits preserve unrelated JSON fields. A profile with a newer file format or unreadable metadata can be inspected as damaged.

A version started without the launcher (its `Longshot.exe` opened from the version folder, or a shortcut aimed at it) can keep a profile of its own in the version folder, `versions/<version>/profile/`, with its saves, settings and mods. **Remove** on that version says so and keeps it unless its box to delete it too is ticked (unticked each time): the profile moves to **Profiles**, named after the version in the launcher’s language (“Saves from <version>” in English), then the version goes. **Remove everything** in **Settings → Storage** keeps it the same way, unless the saves are ticked for removal too: then it goes with the version. Only a folder named exactly `profile` is kept this way; anything else of the player’s in the version folder still stops the removal.

## Import, export and restore

- **Import** shows detected Hookshot, NX2navi and emulator saves. Expand a location, select a slot and confirm the destination. **Open file** accepts a save ZIP or a standalone `progress.sav`. **Open folder** lets you select slots from another save directory or a local backup. Slots copied one folder too high, into `saves/save/`, are listed first as **In your save folder, but not in use**. Importing one copies it into place and leaves the original where it is, so it stays in this list, and in the number of saves shown when deleting the profile, until you delete it. Dropping a save ZIP on the Saves page also opens its import review.
- **Export** opens Save As for the selected slot. The ZIP contains that slot’s progress and caption. Importing a slot preserves the other slots in the destination profile. Older complete launcher ZIPs can still restore the entire `save/` folder after confirmation.
- **Duplicate** copies the selected save and thumbnail to the next unused slot in the same profile, gives the copy a distinct display name and selects it.
- **Copy to profile** copies or moves just the selected slot. If its slot number is occupied, the launcher looks for a free slot. A move verifies the copied files before removing the source.

Longshot makes a backup before replacing existing saves, then stages the incoming files and swaps in the completed copy. If the game is using the source or destination saves, close it before transferring them. The launcher identifies the blocking process. A Longshot instance using a separate save directory can stay open. Close Hookshot or other emulators if the launcher cannot determine which saves they are using. NX2navi must finish pending save transactions. Source and destination must be separate directories. The launcher refuses linked save files and directories during a transfer.

| Installation | Backup root |
| --- | --- |
| Windows | `%LOCALAPPDATA%\Longshot\save-backups` |
| Linux and Steam Deck | `$XDG_DATA_HOME/longshot/save-backups` or `~/.local/share/longshot/save-backups` |
| Portable | `save-backups/` in the launcher data directory |

## Import from Hookshot

Open **Saves → Import**, expand **Hookshot**, and select a slot. Detected-location import copies the selected slot. A complete save ZIP also carries `account.sav` and `option.sav`. Each `slot_NN/` directory holds `progress.sav` and an optional `caption.sav`. Every entry must be a regular file or directory, and each save file must be between one byte and 4 MiB.

The profile store, save transfers, archive validation and caption reader are in [src/players](../src/players). Run `cargo test players::` to exercise them with synthetic data.
