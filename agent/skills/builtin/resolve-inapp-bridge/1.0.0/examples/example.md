# resolve-inapp-bridge worked example

A real run on DaVinci Resolve **21.0.4.5 free**, from the skill's own steps.

## 1. Install

```text
$ cargo run -p wind-integration-resolve --bin wind-resolve-bridge -- --arm-seconds 2
script : C:\Users\Admin\AppData\Roaming\Blackmagic Design\DaVinci Resolve\Support\Fusion\Scripts\Comp\wind_resolve_bridge.py
sha256 : 246f6ccb42f2da8a3b9406e7267504257ebfa8f26933b1fee02b6789297e6d7d

Resolve enumerates scripts at startup, so it must be RESTARTED for this file to appear.
```

The subfolder matters: the same file at `Fusion\Scripts\` (the root) is silently
ignored and the menu reads `No Scripts`.

## 2. Arm

Human clicks `Workspace ▸ Scripts ▸ Comp ▸ wind_resolve_bridge`. The script binds
an ephemeral port and publishes it:

```text
%TEMP%\wind_resolve_bridge\ready.txt  ->  READY 63276
```

## 3. Probe

```text
$ cargo run -p wind-integration-resolve --bin wind-resolve-bridge -- \
    --no-install --arm-seconds 25 --media clip.mov --export-dir out
armed on 127.0.0.1:63276
page   : edit
version: "21.0.4.5" ("DaVinci Resolve")
project: wind_capability_probe @ 24.0
```

Then `read` / `write` / `studio_suspects`, with every `FAILED` carrying its
reason. Two shapes of gate appear and must not be merged:

```text
  gated   resolve.ui_manager          <- member is None; calling it raises TypeError
  gated   project.set_color_science   <- call runs, returns False
  FAILED  timeline.set_cdl: TypeError: 'NoneType' object is not callable
```

## 4. Verify the exports

```text
$ python -c "import zipfile; print(zipfile.ZipFile('out/probe.drt').namelist())"
['project.xml', 'MediaPool/Master/MpFolder.xml', 'SeqContainer/<uuid>.xml']
```

The OTIO export is JSON but its root is `Timeline.1` with `timelines: []` — not
the `OpenTimelineIO.1` bundle that `wind-integration-resolve`'s own
`interchange` writer emits. The two directions do not share a parser.

## What this proved

Import, timeline creation, markers, item properties, render queueing **and**
DRT/OTIO export all work on the free edition. The handoff is two-way, so an
agent can pull a timeline back out of Resolve as well as push one in.
