"""Render a JSON timeline to mp4 with the machine's ffmpeg, then check the result with ffprobe.

  python render.py timeline.json out.mp4 [--frames NEW_DIR --at 1,4.5]

{"width": 1280, "height": 720, "fps": 30,
 "clips": [{"src": "a.mp4", "in": 0, "out": 4},
           {"src": "b.mp4", "in": 2, "out": 6, "transition": {"type": "fade", "duration": 0.5}}],
 "subtitles": [{"start": 0.5, "end": 3, "text": "Xin chào"}],
 "music": {"src": "m.mp3", "volume": 0.3}}

Paths are relative to the timeline file. ffmpeg gets an argument list (no shell); subtitle text only
travels through a file. Inputs are restricted to local media files and are never modified; the output
must not exist.
"""
from __future__ import annotations

import argparse
import contextlib
import json
import math
import os
import shutil
import subprocess
import sys
from pathlib import Path

# No playlists (m3u8, ffconcat): they can make ffmpeg open other files or URLs.
MEDIA = {".mp4", ".mov", ".mkv", ".webm", ".avi", ".m4v", ".mp3", ".wav", ".m4a", ".aac", ".flac", ".ogg"}
TRANSITIONS = {"fade", "dissolve", "wipeleft", "wiperight", "slideleft", "slideright", "fadeblack", "fadewhite"}
NO_WINDOW = getattr(subprocess, "CREATE_NO_WINDOW", 0)
# Containers only: ffmpeg probes content, so a playlist named .mp4 must be refused too.
FORMATS = "mov,mp4,m4a,3gp,3g2,mj2,matroska,webm,avi,mp3,wav,flac,ogg,aac"
INPUT = ["-protocol_whitelist", "file", "-format_whitelist", FORMATS]


class TimelineError(Exception):
    pass


ROOT: str | None = None  # set by --root: nothing outside it is read or written


def confine(path) -> None:
    """Refuse a path that leaves ROOT once symlinks and junctions are followed."""
    if ROOT is None:
        return
    real = os.path.normcase(os.path.realpath(path))
    if real != ROOT and not real.startswith(ROOT.rstrip(os.sep) + os.sep):
        raise TimelineError(f"Đường dẫn nằm ngoài workspace: {path}")


def set_root(root) -> None:
    global ROOT
    ROOT = None if root is None else os.path.normcase(os.path.realpath(root))


def tool(name: str) -> str:
    """Absolute path of ffmpeg/ffprobe. Never taken from the workspace or the current directory
    (shutil.which looks there first on Windows)."""
    if given := os.environ.get(f"WA_SKILL_{name.upper()}"):
        return given
    here = os.path.normcase(os.path.realpath(os.getcwd()))
    for directory in os.environ.get("PATH", "").split(os.pathsep):
        if not os.path.isabs(directory):
            continue
        path = os.path.join(directory, name + (".exe" if os.name == "nt" else ""))
        if not os.path.isfile(path):
            continue
        real = os.path.normcase(os.path.realpath(path))
        if os.path.dirname(real) == here or (ROOT and real.startswith(ROOT.rstrip(os.sep) + os.sep)):
            continue
        return path
    raise TimelineError(f"Không tìm thấy {name} trên máy. Không tự cài: hãy báo người dùng.")


def run(args: list[str], cwd: str | None = None) -> str:
    r = subprocess.run(args, cwd=cwd, capture_output=True, stdin=subprocess.DEVNULL, creationflags=NO_WINDOW,
                       timeout=1800)
    if r.returncode != 0:
        raise TimelineError(f"{Path(args[0]).stem} lỗi: {r.stderr.decode('utf-8', 'replace')[:800]}")
    return r.stdout.decode("utf-8", "replace")


def probe(path: Path) -> dict:
    out = run([tool("ffprobe"), "-v", "error", *INPUT, "-of", "json",
               "-show_format", "-show_streams", str(path)])
    data = json.loads(out)
    video = next((s for s in data["streams"] if s["codec_type"] == "video"), None)
    return {"duration": float(data["format"].get("duration", 0)),
            "width": video and video["width"], "height": video and video["height"],
            "video": video is not None, "audio": any(s["codec_type"] == "audio" for s in data["streams"])}


def number(value, name: str, low: float, high: float) -> float:
    if isinstance(value, bool) or not isinstance(value, (int, float)) or not math.isfinite(value) \
            or not low <= value <= high:
        raise TimelineError(f"{name} phải là số trong [{low}, {high}], nhận {value!r}")
    return float(value)


def media(base: Path, src, name: str) -> Path:
    if not isinstance(src, str):
        raise TimelineError(f"{name}: thiếu src")
    path = (base / src).resolve()
    confine(path)
    if path.suffix.lower() not in MEDIA or not path.is_file():
        raise TimelineError(f"{name}: không phải tệp media có trên máy: {src!r}")
    return path


def ass_time(seconds: float) -> str:
    centis = round(seconds * 100)
    return f"{centis // 360000}:{centis // 6000 % 60:02}:{centis // 100 % 60:02}.{centis % 100:02}"


def ass_text(text: str) -> str:
    # A word joiner stops "\n", "\h" in user text from being read as ASS escapes; braces would start a tag.
    text = text.replace("\\", "\\\u2060").replace("{", "\\{").replace("}", "\\}")
    return text.replace("\r\n", "\n").replace("\r", "\n").replace("\n", "\\N")


def subtitles_file(items: list, width: int, height: int, total: float) -> str:
    size = max(16, height // 18)
    lines = ["[Script Info]", "ScriptType: v4.00+", f"PlayResX: {width}", f"PlayResY: {height}", "",
             "[V4+ Styles]",
             "Format: Name, Fontname, Fontsize, PrimaryColour, OutlineColour, BorderStyle, Outline, Alignment, "
             "MarginL, MarginR, MarginV, Encoding",
             f"Style: S,Arial,{size},&H00FFFFFF,&H00000000,1,2,2,{width // 20},{width // 20},{height // 14},1",
             "", "[Events]", "Format: Layer, Start, End, Style, Name, MarginL, MarginR, MarginV, Effect, Text"]
    for i, item in enumerate(items):
        start = number(item.get("start"), f"subtitles[{i}].start", 0, total)
        end = number(item.get("end"), f"subtitles[{i}].end", start, total + 0.5)
        lines.append(f"Dialogue: 0,{ass_time(start)},{ass_time(end)},S,,0,0,0,,{ass_text(str(item.get('text', '')))}")
    return "\n".join(lines) + "\n"


def build(timeline: dict, base: Path, work: Path) -> tuple[list[str], dict]:
    """ffmpeg arguments (without the output path) and what the result should look like."""
    width = int(number(timeline.get("width", 1280), "width", 16, 7680))
    height = int(number(timeline.get("height", 720), "height", 16, 4320))
    if width % 2 or height % 2:
        raise TimelineError("width và height phải là số chẵn")
    fps = int(number(timeline.get("fps", 30), "fps", 1, 120))
    clips = timeline.get("clips")
    if not isinstance(clips, list) or not 1 <= len(clips) <= 100:
        raise TimelineError("clips phải có từ 1 đến 100 mục")
    args = [tool("ffmpeg"), "-hide_banner", "-loglevel", "error", "-nostdin", "-n"]
    graph, total = [], 0.0

    for i, clip in enumerate(clips):
        path = media(base, clip.get("src"), f"clips[{i}]")
        info = probe(path)
        if not info["video"]:
            raise TimelineError(f"clips[{i}]: không có hình")
        start = number(clip.get("in", 0), f"clips[{i}].in", 0, info["duration"])
        end = number(clip.get("out", info["duration"]), f"clips[{i}].out", 0, info["duration"] + 0.05)
        length = round((end - start) * fps) / fps
        if length <= 0:
            raise TimelineError(f"clips[{i}]: out phải lớn hơn in")
        args += [*INPUT, "-ss", f"{start:.3f}", "-t", f"{length:.6f}", "-i", str(path)]
        graph.append(f"[{i}:v]scale={width}:{height}:force_original_aspect_ratio=decrease,"
                     f"pad={width}:{height}:(ow-iw)/2:(oh-ih)/2,setsar=1,fps={fps},format=yuv420p,"
                     f"tpad=stop_mode=clone:stop_duration=1,trim=duration={length:.6f},setpts=PTS-STARTPTS,"
                     f"settb=AVTB[v{i}]")
        source = f"[{i}:a]aresample=48000,aformat=channel_layouts=stereo,apad," if info["audio"] \
            else "anullsrc=r=48000:cl=stereo,"
        graph.append(f"{source}atrim=duration={length:.6f},asetpts=PTS-STARTPTS[a{i}]")
        if i == 0:
            video, audio, total = "v0", "a0", length
            continue
        transition = clip.get("transition")
        if transition:
            kind = transition.get("type", "fade")
            if kind not in TRANSITIONS:
                raise TimelineError(f"transition.type phải thuộc {sorted(TRANSITIONS)}")
            overlap = number(transition.get("duration", 0.5), "transition.duration", 1 / fps,
                             min(length, total) - 1 / fps)
            graph.append(f"[{video}][v{i}]xfade=transition={kind}:duration={overlap:.6f}:"
                         f"offset={total - overlap:.6f},fps={fps},settb=AVTB[vj{i}]")
            graph.append(f"[{audio}][a{i}]acrossfade=d={overlap:.6f}[aj{i}]")
            total += length - overlap
        else:
            graph.append(f"[{video}][{audio}][v{i}][a{i}]concat=n=2:v=1:a=1[vc{i}][aj{i}]")
            graph.append(f"[vc{i}]fps={fps},settb=AVTB[vj{i}]")
            total += length
        video, audio = f"vj{i}", f"aj{i}"

    if music := timeline.get("music"):
        path = media(base, music.get("src"), "music")
        if not probe(path)["audio"]:
            raise TimelineError("music: tệp không có âm thanh")
        volume = number(music.get("volume", 0.3), "music.volume", 0, 4)
        args += [*INPUT, "-i", str(path)]
        graph.append(f"[{len(clips)}:a]aresample=48000,aformat=channel_layouts=stereo,volume={volume},apad,"
                     f"atrim=duration={total:.6f}[music]")
        graph.append(f"[{audio}][music]amix=inputs=2:duration=first:normalize=0,alimiter=limit=0.95[mix]")
        audio = "mix"

    if subs := timeline.get("subtitles"):
        (work / "subs.ass").write_text(subtitles_file(subs, width, height, total), encoding="utf-8")
        graph.append(f"[{video}]subtitles=subs.ass[sub]")  # a fixed name: ffmpeg runs inside `work`
        video = "sub"

    args += ["-filter_complex", ";".join(graph), "-map", f"[{video}]", "-map", f"[{audio}]",
             "-c:v", "libx264", "-preset", "veryfast", "-crf", "20", "-pix_fmt", "yuv420p",
             "-c:a", "aac", "-b:a", "160k", "-t", f"{total:.6f}", "-movflags", "+faststart"]
    return args, {"duration": total, "width": width, "height": height}


@contextlib.contextmanager
def work_dir(parent):
    """A scratch directory that inherits the parent's permissions. tempfile's 0o700 directories
    (Python 3.12.4+ on Windows) cannot be written from WindAgent's restricted sandbox."""
    path = Path(parent) / f".work-{os.urandom(6).hex()}"
    path.mkdir()
    try:
        yield path
    finally:
        shutil.rmtree(path, ignore_errors=True)


def render(timeline_path: Path, out: Path) -> dict:
    confine(timeline_path)
    confine(out)
    out = out.resolve()
    if out.exists() or out.suffix.lower() != ".mp4":
        raise TimelineError(f"Tệp đích phải là .mp4 chưa tồn tại: {out}")
    timeline = json.loads(timeline_path.read_text(encoding="utf-8-sig"))
    with work_dir(out.parent) as work:
        args, want = build(timeline, timeline_path.resolve().parent, work)
        staged = work / "out.mp4"
        run(args + [str(staged)], cwd=str(work))
        got = probe(staged)
        if (abs(got["duration"] - want["duration"]) > 0.25 or (got["width"], got["height"]) !=
                (want["width"], want["height"]) or not got["audio"]):
            raise TimelineError(f"Kiểm lại thất bại: mong {want}, nhận {got}")
        os.rename(staged, out)
    return got


def frames(video: Path, directory: Path, times: list[float]) -> list[str]:
    confine(directory)
    directory.mkdir(parents=True, exist_ok=False)
    out = []
    for t in times:
        target = directory.resolve() / f"frame_{t:g}.png"
        run([tool("ffmpeg"), "-hide_banner", "-loglevel", "error", "-nostdin", "-ss", f"{t:.3f}",
             "-i", str(video.resolve()), "-frames:v", "1", str(target)])
        out.append(str(target))
    return out


def main(argv: list[str] | None = None) -> int:
    ap = argparse.ArgumentParser(allow_abbrev=False)
    ap.add_argument("--root", help="refuse any path outside this directory")
    ap.add_argument("timeline", type=Path)
    ap.add_argument("out", type=Path)
    ap.add_argument("--frames", type=Path, help="new directory for still frames of the result")
    ap.add_argument("--at", default="1", help="comma separated seconds for --frames")
    a = ap.parse_args(argv)
    sys.stdout.reconfigure(encoding="utf-8")
    try:
        set_root(a.root)
        if a.frames:
            confine(a.frames)  # before rendering, so a bad directory leaves no output
        result = {"ok": True, "out": str(a.out), **render(a.timeline, a.out)}
        if a.frames:
            result["frames"] = frames(a.out, a.frames, [float(t) for t in a.at.split(",")])
    except (TimelineError, OSError, ValueError, KeyError, TypeError, AttributeError,
            subprocess.TimeoutExpired) as e:
        print(json.dumps({"ok": False, "error": str(e)}, ensure_ascii=False))
        return 1
    print(json.dumps(result, ensure_ascii=False))
    return 0


if __name__ == "__main__":
    raise SystemExit(main())
