---
name: video-editing
description: Use when cutting, joining or captioning video - write a JSON timeline (clips, transitions, subtitles, music, frame size), render it with ffmpeg and verify the result
---

# Video Editing

Source files are never modified. The output must be a new `.mp4`.

## Script

`scripts/render.py`, relative to this skill's folder. Needs Python 3.10+, `ffmpeg` and `ffprobe` on PATH. If any is missing, say which and stop; install nothing on your own.

```
python scripts/render.py timeline.json out.mp4 [--frames NEW_DIR --at 1,4.5]
```

## Timeline

```json
{"width": 1080, "height": 1920, "fps": 30,
 "clips": [{"src": "a.mp4", "in": 0, "out": 4},
           {"src": "b.mp4", "in": 2, "out": 6, "transition": {"type": "fade", "duration": 0.5}}],
 "subtitles": [{"start": 0.5, "end": 3, "text": "Xin chào"}],
 "music": {"src": "m.mp3", "volume": 0.3}}
```

- Paths are relative to the timeline file; local media files only (no URLs, no playlists).
- `in`/`out` are seconds in the source. Other aspect ratios are padded, not cropped.
- Subtitle times are seconds in the result. A transition shortens the result by its duration.
- Transitions: fade, dissolve, wipeleft, wiperight, slideleft, slideright, fadeblack, fadewhite.

## Verify

`"ok": true` means ffprobe confirmed duration, frame size and audio. That does not show the picture is right: render `--frames` at each cut and subtitle and look at them before reporting. If you cannot view images, give the user the frame paths and say the picture was not checked. Use only material the user supplied or may use.
