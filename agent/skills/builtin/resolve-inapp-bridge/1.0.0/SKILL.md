# resolve-inapp-bridge skill

Drive a **DaVinci Resolve Free** install from WindAgent. Free has no external
scripting, so the only scripted lane is a script Resolve runs itself. This skill
is the procedure that was verified on Resolve 21.0.4.5 free; the companion crate
is `features/film/resolve/wind-integration-resolve`.

> **Status 2026-10-04 — the crate left the workspace.** `wind-integration-resolve`
> is no longer a member of `[workspace]`, so the `cargo run -p
> wind-integration-resolve` / `cargo test -p wind-integration-resolve` commands
> quoted below now fail with "package ID specification ... did not match any
> package". The source is still on disk and still correct; it is simply no longer
> built or tested by the workspace. Until it is wired into a composition root or
> re-admitted as a member, treat the commands below as reference output from the
> 2026-10-03 baseline rather than as steps you can run today. Restoring them is
> one line in `Cargo.toml` plus one `[[wiring_debt]]` entry.

## When to use

- The user wants WindAgent to cut/assemble/render in Resolve and only the
  **free** edition is installed.
- You need to know what a given Resolve install can actually do before
  promising an operation.

## When not to use

- **DaVinci Resolve Studio is installed** — use the external scripting lane
  instead; it needs no menu click and no restart.
- The task is "put this timeline in Resolve" and nobody will click a menu —
  the interchange lane (the `interchange` module) is a file handoff and always
  available.

## The one fact that saves hours

Three lanes exist. Two of them are unavailable on free:

| Lane | Free | Needs |
|---|---|---|
| external (socket) | ✗ | Studio licence |
| **in-app (this skill)** | ✓ | one manual menu click |
| interchange (file) | ✓ | nothing |

**Do not upgrade to 21.1 to "fix scripting".** 21.1 removes in-app Python from
the free edition (`Workspace ▸ Scripts` ignores `.py` entirely, no warning),
while external scripting stays Studio-only. Upgrading destroys the only scripted
lane that works. 21.0.4.5 is the correct floor.

## Preconditions

- Resolve **21.0.4.5 or earlier**. Check `Resolve.exe` `ProductVersion`.
- A project is open (the Workspace menu only exists with a project open).
- `ffmpeg` on PATH to make a probe clip: the machine may have no video at all.
  ```text
  ffmpeg -y -f lavfi -i "testsrc2=size=1920x1080:rate=24:duration=6" \
         -f lavfi -i "sine=frequency=440:duration=6" \
         -c:v libx264 -pix_fmt yuv420p -c:a aac -shortest probe_a.mp4
  ```
- **Use a throwaway project.** The probe writes to it, and see "Recovery".

## Sequence

1. **Install the bridge script.**

   ```text
   cargo run -p wind-integration-resolve --bin wind-resolve-bridge -- --arm-seconds 2
   ```

   It writes `%APPDATA%\Blackmagic Design\DaVinci Resolve\Support\Fusion\Scripts\Comp\wind_resolve_bridge.py`
   and prints the SHA-256. If the file is **new**, Resolve must be restarted —
   it enumerates scripts at startup. If the file **changed**, no restart is
   needed: the contents are read again on every menu click.

2. **Restart Resolve and open a project.**

3. **Arm it — one click, by a human.** In Resolve:
   `Workspace ▸ Scripts ▸ Comp ▸ wind_resolve_bridge`.
   The script binds a loopback port and writes `READY <port>` to
   `%TEMP%\wind_resolve_bridge\ready.txt`.

4. **Ask the bridge what it can do.** Never hardcode the op list:

   ```text
   op: list_ops   ->   { "ops": [...71 names...], "count": 71 }
   ```

5. **Collect the capability matrix.**

   ```text
   cargo run -p wind-integration-resolve --bin wind-resolve-bridge -- \
     --no-install --arm-seconds 30 --media <clip.mp4> --export-dir <dir>
   ```

6. **Verify a cut round-trips** before promising a trim:

   ```text
   cargo run -p wind-integration-resolve --bin wind-resolve-bridge -- \
     --no-install --arm-seconds 30 --round-trip <dir>\round.edl
   ```

   It reads the current timeline out, writes an EDL, loads it back and compares
   clip count and total frames. `ROUND TRIP OK` is the only acceptable result.

## Measured capability on free 21.0.4.5

**Works (15 read, 18 write).** version, product, page, project name/frame
rate/resolution, `GetTimelineByIndex` enumeration, bin tree, import media
(batch), create timeline (empty and from clips), `append` with source in/out +
`trackIndex` + `recordFrame`, 6-argument markers, add/name/lock tracks,
enumerate and delete items (incl. ripple), export DRT/OTIO/EDL/AAF,
`RenderWithQuickExport`, and **import of EDL and DRT**.

**Gated — four distinct shapes, never merge them:**

| Shape | Measured |
|---|---|
| member is `None` ⇒ `TypeError` | `UIManager`, `GetGallery`, `GetTimelineList`, `SetCurrentPage`, `Timeline.SetCDL`, `Timeline.SetLUT`, `MediaPoolItem.GetNumberOfStreams` |
| returns falsy | `SetRenderSettings` (**always**), `SetCurrentRenderFormatAndCodec`, `TimelineItem.SetCDL`, `AddFusionComp`, `ExportCurrentFrameAsStill`, `SetSetting(colorScienceMode/gpuProcessingMode)` |
| returns `null` | **`TimelineItem.GetProperty()` for every key** ⇒ transform, crop, opacity and composite are unavailable |
| modal dialog | creating a timeline whose name already exists ⇒ **freezes bridge and UI** |

Three facts that contradict a quick reading of Blackmagic's docs:

1. `GetTimelineList` is `None` here, but **`GetTimelineByIndex` works** — it is the
   only way to enumerate timelines, and without it an agent can create a
   timeline and never return to it.
2. `SetRenderSettings` returns `False` for every dict, so **`AddRenderJob` is
   unreachable**. The only working render is `RenderWithQuickExport`.
3. **Only EDL and DRT import.** OTIO, AAF, FCPXML, CSV and ALE all *export*
   without error and are then *refused* on import.

## Acceptance

- `wind-resolve-bridge` prints `armed on 127.0.0.1:<port>` and a `page` line.
- Every op is one of `works` / `gated` / `FAILED`, and every `FAILED` carries
  its reason. A verdict with no reason is not a result.
- `export_drt` produces a ZIP containing `project.xml` and
  `SeqContainer/<uuid>.xml`.
- `--round-trip` prints `ROUND TRIP OK`.
- Any export you rely on has a **non-zero size**. `Export` returns `True` for
  `EXPORT_FCPXML_1_10` and writes a 0-byte file; that is measured, not guessed.

## Recovery

- **`not armed` / no handshake** — the menu click did not happen, or the script
  is not in a subfolder, or Resolve was not restarted after installing a *new*
  script. Check the file is at `Scripts\Comp\`, not `Scripts\`: a root-level
  script is silently ignored and the menu reads `No Scripts`.
- **The bridge stopped answering mid-session** — a modal dialog is up. A
  duplicate timeline name raises one, and so does touching a Studio-only
  feature. Dismiss it in the Resolve window. This is also why no op may trigger
  a dialog: the script runs on Resolve's main scripting thread.
- **Writes to the media pool suddenly return nothing** (`AddSubFolder` → `None`,
  `ImportMedia` → `[]`, `ImportTimelineFromFile` → `None`) while reads and
  exports still work — the session is spent, **not the project**. Restart
  Resolve. Repeated probe runs in one session cause this; re-arm with a restart
  between runs.
- **Every op raises `'NoneType' object is not callable`** — the script's
  `handle()` function was shadowed by a `with ... as handle` file variable. Do
  not name a file variable `handle` in the bridge script.
- **Second call fails with `os error 10053`** — the client reused one socket.
  The script closes the connection after every reply; open a fresh connection
  per command.
- **Stale script installed** — `BRIDGE_SCRIPT` is `include_str!`, so editing the
  `.py` needs a `cargo build` before re-installing, or the installer writes the
  old bytes and reports "unchanged".
- **`FAILED` on a timeline op but read ops are fine** — there is no current
  timeline. The bridge reports this as `type: "NoTimeline"`, which is *not* an
  edition gate.
- **An import works once then stops working** — a bin polluted with
  timeline-items and duplicate names. `CreateTimelineFromClips` refuses a bin
  containing timelines, and duplicate bin names make name lookup ambiguous.

## Boundary: what this skill does not do

- It does **not** remove the human click. That is documented Blackmagic
  behaviour, and it applies to Studio too.
- It does not grade or composite on free. `SetProperty`, `SetCDL` and
  `AddFusionComp` are all inert; `UIManager` is `None`, so no dialogs, no button
  presses, no readouts.
- It does not change clip speed. No `SetProperty` key covers it.
- It does not create transitions in the UI. There is no transition API at all,
  so a transition is baked into the interchange document instead.
- It does not verify pixels. Decode the rendered file separately.
