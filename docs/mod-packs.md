# Playing with mod packs

Use a pack when you want a separate playthrough, such as a randomizer with its own tracker and saves. **Home → Mod pack → None** returns to the ordinary profile. You can switch as often as you like without uninstalling anything.

![Installed packs and the available actions for a sample pack](images/launcher-mod-packs.png)

## Try a pack

1. Choose the player in the top bar. Install a recent Longshot version with pack support under **Versions** if you have not already done so.
2. Open **Mod packs → Add mod packs**. Search by name or enter a tag. The list comes from the repositories you enabled in **Mods → Manage repositories**. Select a result to see its description, screenshots, supported versions, mods and permissions.
3. Choose **Review install**. Check each mod, including those that start switched off. Pay particular attention to code built into the game and unsafe permissions. A withdrawn release or mod carries a warning. Cancel if the list or source is unexpected.
4. Choose **Install**. After it finishes, select the pack in **Installed**. Use **Prepare now** to have it ready before playing, or choose **Play** to prepare what it needs at launch. If a review appears, read what the listed mods want to do before accepting.
5. On **Home**, choose the pack in the **Mod pack** selector. The **Version** and **Save** selectors now show that pack's choices. Start a new adventure or pick one of its saves. Each player remembers their own selection.

If someone sends you a `.lsmodpack`, use **Mod packs → From file…**, drag it onto the launcher, or use **Open with** in your file manager and choose Longshot Launcher. A `longshot://modpack/owner/name` link opens the Longshot Mods release for review when the launcher is registered for those links. A file or link alone cannot approve an install. If the launcher is already open, finish any dialog first.

For a single mod, open a link such as `longshot://mod/alex/tracker`. It goes to **Mods → Add mods** for the current player's ordinary profile and looks up that exact compatible ID on Longshot Mods. Choose **Install** to start the normal review. The link leaves the Home pack selection unchanged. To add that mod to a pack, open **Mod packs → Installed → your pack → Mods** and search there.

The installed Windows launcher and the Linux desktop entry register the `longshot:` scheme. If a browser asks, select Longshot Launcher. A portable copy without a desktop association can also take a link on its command line.

### What approving a source does

A pack can name a mod from an additional repository. Check the address and signing key with the author before choosing to add it. Accept only sources you intend to use. Adding a source opens another review with the newly available mods and their permissions. Check the resulting list and confirm again to install. Declining the source leaves those mods out, and the launcher reports an incomplete pack. Check the missing names before playing. If you change your mind, add the source in **Manage repositories**, then install a fresh copy.

The builder checks downloaded and bundled mods against the pack's exact versions and hashes. Downloaded source mods already present on the PC can be reused across profiles. Each pack has its own trust decisions. Installing a pack gives its mods no automatic code approval. A change in code or permissions can require a new review before preparation or play.

## Choose the right list and saves

| To change | Open |
| --- | --- |
| The profile's usual mods or saves | **Mods** or **Saves** in the main navigation, even when Home has a pack selected |
| A pack's mods | **Mod packs → Installed → your pack → Mods** |
| A pack's saves | **Mod packs → Installed → your pack → Saves** |
| The pack to play, its version or its starting save | **Home** |
| The profile to play without a pack | **Home → Mod pack → None** |

Check the **Editing** header before changing a pack. Use the back link to return to its details. The scoped Mods page supports the usual add, remove, reorder, version, switch and settings actions. You can edit a different pack from the one chosen on Home. The game's own Mods tab edits the pack you launched.

A pack keeps its own mods, their settings, approvals, saves, starting slot and mod storage. Even a mod's global storage starts separately. Game files and the profile's general game settings are shared. Opening a pack for the first time can show an empty save picker even if your profile already has saves.

Some mods use a separate save profile for each mod combination or seed. Home and Saves show the account used on the pack's last run. Look for **Last run** in the save picker and editing header. After changing these mods or their seed, start and close the game once before managing the new account. Identical slot numbers keep separate names in each account. A full pack backup includes all accounts.

## Create a pack

Choose **New mod pack**, give it a name and optionally choose a PNG icon. Leave **Copy profile mods and settings** clear to start empty. Select it to start from your ordinary profile's mod list, order, switches and mod settings. New packs start with their own saves. Open **Mods** on the new pack to finish the list and test it with **Play**.

For an experiment on an existing pack, choose **Duplicate**, give the copy a new name and choose whether to **Include saves**. You can have both copies installed together. A direct save transfer between a pack and the ordinary profile is unavailable.

## Update a pack you customised

1. Use **Refresh** in **Installed** to check the sources. Select a pack with an update indicator and choose **Update**. For a file installation, open the newer file with the same pack ID.
2. Check the added, removed and changed mods. Check the resulting list of enabled, disabled, local and missing mods. Review the required, optional and new permissions and the rebuild notice. Changing a conflict choice opens a fresh review before anything is replaced. If a required mod remains off, the review warns about unmet dependencies. Open the pack’s **Mods** page and enable the required mod before playing. If a save may depend on a removed mod, select **Export saves first** and keep the ZIP outside the pack folder.
3. Resolve any conflicts. For example, if you pinned a tracker to a different version and the author also changed it, the release's version is the default. Choose **Keep my version** to retain your pin.
4. Choose **Update** to apply the review. If you would rather keep both releases, choose **Install another copy** and review that installation instead.

The builder carries forward your switches, additions and removals when possible. The new release supplies its order and presets. Your own settings and saves remain. **Reset to pack** restores the installed release's mod list and presets and keeps the saves. Packs you made yourself have no upstream update.

## Export a pack

![An example export with the version, summary and Markdown file chooser](images/launcher-mod-pack-export.png)

Choose **Export** in the pack's details. Give it an ID such as `alex/race-night`, a new version such as `1.1.0`, a Longshot version range, a short summary and a description. Check the name and optionally choose a square PNG icon for the pack. The listing uses the same name and icon across versions. Each release can have its own description, optional long description in a Markdown file (up to 64 KiB) and up to eight PNG or JPEG screenshots. Each picture must fit within 4 MiB and measure between 16 and 4096 pixels on each side. Use **Clear selected files** to start over. Review the mod list and choose whether to include your changed mod settings as presets. Export writes a `.lsmodpack` to the location you choose. Keep the same ID for later releases.

A manual mod is bundled in the file. Check the listed names and make sure you may share each one. A pack containing bundled mods or mods from another repository cannot be published on Longshot Mods. Replace those mods with their Longshot Mods releases before exporting a public pack. Keep game files, keys, saves and anything made from the game on your own PC. Exporting a pack is separate from making a save backup.

### Publish a new version

Host the exported file at a permanent HTTPS address. On [Publish a pack](https://longshot-mods.magicbean.dev/packs/submit/), paste the direct download link and choose **Preview release**. Check the mod list and the listing imported from your file. Changing the name or icon here affects every release. Changes to the description, long description and screenshots apply only to this version.

Add an optional **Changelog** on the site before you submit. Mention any changed mods or presets and what players should do before updating. Players can read these notes under **Releases**. See the [pack submission guide](https://git.magicbean.dev/MagicBeanDev/LongshotMods/src/branch/main/docs/mod-packs.md) for approval and hosting requirements.

## Versions, storage and recovery

- **Play or Select is greyed out.** Installing or replacing a version starts a fresh compatibility check. You can stay on **Versions** while the list refreshes. To see why a version is unavailable, open the **Version** picker on **Home**. If it says **Checking…**, wait for the result. You can select the version once the launcher confirms it works with your pack.

- **A version is disabled.** Read the reason in the version picker. The pack's version range and enabled mods both matter. The profile's version is preferred on first install if it fits. Otherwise the launcher looks for a compatible installed version. For a release without published compatibility data, only the range is known. Main and pull request versions can be checked after they are built.
- **Preparing takes time.** A code mod can require a game build of several GiB. The details show pack files and the build's share separately. Different code lists can have separate builds. Packs with the same accepted code can share a build. Switching packs does not itself start a build. After a version change, use **Prepare now** if you want to do the work before playing.
- **Removing a version is blocked.** A pack still holds its last prepared build. Select the pack on Home, choose another compatible version and prepare it successfully. Check other profiles for packs using the same version.
- **The selected pack is missing.** Select **None**, check the player and reconnect the drive containing the launcher data. Use **Open folder** on an installed pack to locate its files. Avoid editing the original files under `release/`.
- **The builder does not understand pack commands.** Install a version with pack support and select it for your profile. Existing saves and ordinary profiles remain usable.
- **Deleting a pack.** Close the game. Choose **Delete**, check the name and save count, then select **Export saves first** if you need a backup. Save the ZIP outside the pack folder and confirm. The ZIP preserves the committed save tree, including separate save profiles created by mods, and any per-save and pack mod storage. For a local restore, close the game and extract it into a separate copy of the same pack, keeping the `saves/` and `modstore/` paths. The slot importer is for individual game saves. Keep the whole pack folder if you also need the original mods and settings. Deleting a player also removes all packs under that profile.

Each installed pack lives under `profiles/<player>/modpacks/<folder>/` in the [launcher data folder](paths.md). See [Profiles and saves](saves.md) for save backups and [the builder interface](builder.md#pack-scope) for the commands behind the launcher.
