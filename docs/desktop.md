# OpenFax desktop

## Set up a sending profile

In **Settings → SIP sending profiles**, add a named profile with the registrar IP address, optional port, username, and password. Save it, then choose a PDF, the profile, and the destination number in **Send**. Use **Advanced for this fax** to override the route, resolution, report language, or fax header and footer. The preview reflects imprint changes.

The profile editor opens on **Connection**. Use **Header and footer** for sender details and templates, and **Print appearance** for the font, placement, margins, and backdrop. **Save settings** stays visible while you scroll.

Use **Test connection** on **Connection** to check the current registrar and SIP credentials before saving or sending. A successful test confirms that the registrar accepted authentication and removed the temporary registration. The test uses SIP registration only.

| Route | Behavior |
| --- | --- |
| Automatic | Starts over G.711 PCMA. Accepts a compatible peer-requested T.38 switch before fax training. Otherwise continues over audio in the same call. |
| Audio only | Uses G.711 PCMA for the full call. |
| T.38 required after audio setup | Starts over audio and waits for a T.38 switch before sending pages. |
| Direct T.38 | Offers T.38 in the initial SIP INVITE. Some peers reject this offer with SIP 488. |

When the attempt finishes, open the report from the result screen or choose **New fax**. Closing during a send lets you keep the app open, request an abort, or force close. Force closing can leave delivery uncertain and the archive incomplete.

## Settings and fax imprints

OpenFax uses the first valid settings location in this order.

1. `OPENFAX_SETTINGS_PATH`
2. `settings_path` in a `config.json` next to the executable, for example `{"version":"0.3.1","settings_path":"profiles/settings.json"}`
3. `$XDG_CONFIG_HOME/openfax/settings.json` or `~/.config/openfax/settings.json` on Linux, and `%APPDATA%\openfax\settings.json` on Windows

Overrides expand `$NAME`, `${NAME}`, and `%NAME%`. Relative paths resolve next to the executable. The active path appears beside **Save settings**. Restart OpenFax after changing an override.

Set the interface and report languages independently. The report and the fax imprint also have separate date formats, time formats, and time zones.

Each outgoing fax header and footer has left, center, and right fields. Choose **Scale page to make room** to reserve space, or **Overlay text** to draw over the page. The optional overlay backdrop lightens only the area around visible text. New profiles use Ubuntu Light at 12 pt, 6 mm margins, and a 55% backdrop by default.

| Placeholder | Value |
| --- | --- |
| `$date`, `$time`, `$datetime`, `$timezone` | Attempt date, time, combined date and time, or time zone |
| `$name_sender`, `$phone_sender` | Configured sender name and fax number |
| `$name_dest`, `$phone_dest` | Recipient name and dialed fax number |
| `$device` | Sending profile label |
| `$cur_page`, `$total_page` | Current page number and total pages |

For example, put `$name_sender $datetime` on the left and `Page $cur_page / $total_page` on the right. Use `$$` for a literal dollar sign. Each field fits one line.

## SIP password storage

**Save settings** stores SIP passwords in Windows Credential Manager or the Linux Secret Service keyring. Re-enter the password after moving a profile to another computer or user account. Use **Keep SIP password for this session only** when you prefer in-memory storage or the keyring is unavailable. The CLI accepts passwords via `--password-stdin`.

## History and reports

In **History**, choose **View attempt details** to see the outcome and actions for an attempt. Use **Open report** there to open the file. Search by filename or recipient and filter by outcome. Deleting an archived attempt permanently removes its bundle, including the archived source copy, report, images, and logs. **Delete matching attempts** uses the active filters across all pages. With no filters it becomes **Delete all results**. Both actions ask for confirmation.

Change the archive location under **Settings → Language and archive**. The defaults are `$XDG_DATA_HOME/openfax/archive` or `~/.local/share/openfax/archive` on Linux, and `%LOCALAPPDATA%\openfax\archive` on Windows. See the [evidence recorded in an archive](design.md#archive-and-report-evidence).

## Software updates

The desktop checks GitHub for stable releases on startup by default. Disable automatic checks or use **Check now** under **Settings → Software updates**. Install preview releases manually.

OpenFax checks `OPENFAX_UPDATE_REPO`, then `update_repo` in the executable-adjacent `config.json`, then uses the build’s expected repository. CI embeds the repository that built the binary. Local builds default to `j-frei/OpenFax` and can set `OPENFAX_BUILD_REPO` at compile time. Use a public `owner/repo` or a GitHub repository or releases URL. Restart after changing a runtime override. The version and active channel appear at the lower left. Settings and the update confirmation show a warning when the active repository differs from the expected one.

Installation requires confirmation. The updater waits for active sends, verifies the download size and SHA-256 against GitHub's asset metadata, then replaces the executable and restarts. A protected installation may prompt for administrator approval on Windows or graphical polkit authorization on Linux.

## Desktop icon and launcher

After a [Linux release build](build-spandsp.md#linux), run these commands from the repository root. Make sure `~/.local/bin` is on the graphical session's `PATH`, or set the installed launcher's `Exec` to the absolute executable path.

```sh
data_home=${XDG_DATA_HOME:-$HOME/.local/share}
install -Dm755 desktop/target/release/OpenFax-Desktop "$HOME/.local/bin/OpenFax-Desktop"
install -Dm644 desktop/assets/openfax-desktop.desktop "$data_home/applications/openfax-desktop.desktop"
install -Dm644 desktop/assets/openfax.svg "$data_home/icons/hicolor/scalable/apps/openfax-desktop.svg"
```

After editing `desktop/assets/openfax.svg`, regenerate the bundled desktop and Windows icons with `rsvg-convert` and `icotool`.

```sh
icon_tmp=$(mktemp -d)
for size in 16 24 32 48 64 128 256; do
  rsvg-convert -w "$size" -h "$size" desktop/assets/openfax.svg -o "$icon_tmp/$size.png"
done
cp "$icon_tmp/128.png" desktop/assets/openfax.png
icotool -c -o desktop/assets/openfax.ico \
  "$icon_tmp/16.png" "$icon_tmp/24.png" "$icon_tmp/32.png" "$icon_tmp/48.png" \
  --raw="$icon_tmp/64.png" --raw="$icon_tmp/128.png" --raw="$icon_tmp/256.png"
```
