---
name: video-editing
description: Use when cutting, joining or captioning video - write a JSON timeline (clips, transitions, subtitles, music, frame size), render it with ffmpeg and verify the result
requires-tools: skill_script
---

# Video Editing

Source files are never modified. The output must be a new `.mp4`.

## Script

Run `render.py` with the `skill_script` tool: `{"skill":"video-editing","script":"render.py","args":["timeline.json","out.mp4","--frames","shots","--at","1,4.5"]}` (`--frames` is optional). Paths must be inside the workspace. It needs Python, `ffmpeg` and `ffprobe`; if the tool or one of them is missing, say which and stop; install nothing on your own.

## Timeline

```json
{"width": 1080, "height": 1920, "fps": 30,
 "clips": [{"src": "a.mp4", "in": 0, "out": 4},
           {"src": "b.mp4", "in": 2, "out": 6, "transition": {"type": "fade", "duration": 0.5}}],
 "subtitles": [{"start": 0.5, "end": 3, "text": "Xin chào"}],
 "music": {"src": "m.mp3", "volume": 0.3}}
```

- Sources are relative to the timeline file, `out` and `--frames` to the workspace root; local media files only (no URLs, no playlists).
- `in`/`out` are seconds in the source. Other aspect ratios are padded, not cropped.
- Subtitle times are seconds in the result. A transition shortens the result by its duration.
- Transitions: fade, dissolve, wipeleft, wiperight, slideleft, slideright, fadeblack, fadewhite.

## Verify

`"ok": true` means ffprobe confirmed duration, frame size and audio. That does not show the picture is right: render `--frames` at each cut and subtitle and look at them before reporting. If you cannot view images, give the user the frame paths and say the picture was not checked. Use only material the user supplied or may use.
