"""WindAgent in-app bridge for DaVinci Resolve.

Dropped into `Fusion/Scripts/<subfolder>/` and run from
`Workspace > Scripts`. Blackmagic injects a live `resolve` global here — no
socket, no `scriptapp`, no `External scripting using` preference. That is the
only scripted lane that works on the free edition.

It binds an ephemeral loopback port, publishes it through a small file, and
then serves newline-delimited JSON commands against the live `resolve` object.
The external side is `wind_integration_resolve::inapp::BridgeClient`.

Threading note: this runs on Resolve's main scripting thread, so every command
is synchronous and blocks the UI. Every op that can address several objects at
once takes a list, because one round trip costs a new TCP connection and a
render/import can outlast the client's read timeout.

Registry: ops are declared with `@op("name")` so the dispatch table, the
`list_ops` reply and the capability matrix cannot drift apart.
"""

import json
import os
import socket
import sys
import time
import traceback

# Where the external client looks for the handshake. Overridable so several
# Resolve instances can run side by side without fighting over one file.
STATE_DIR = os.environ.get(
    "WIND_RESOLVE_BRIDGE_DIR",
    os.path.join(os.environ.get("TEMP", "/tmp"), "wind_resolve_bridge"),
)
PORT_FILE = os.path.join(STATE_DIR, "port.txt")
READY_FILE = os.path.join(STATE_DIR, "ready.txt")

# 0 means "serve until Resolve exits". A positive value is a hard cap so a
# forgotten bridge cannot outlive the session indefinitely.
LIFETIME_SECONDS = int(os.environ.get("WIND_RESOLVE_BRIDGE_TTL", "0") or 0)
ACCEPT_TIMEOUT = 10.0


class BridgeError(Exception):
    """A request the bridge understood but could not satisfy.

    Carries a human reason rather than a traceback: the caller is an agent that
    will act on this string, and "no project open" is actionable where a
    `TypeError` is not.
    """


OPS = {}


def op(name):
    """Register a command handler. `name` is what the client sends as `op`."""

    def wrap(fn):
        OPS[name] = fn
        return fn

    return wrap


# --------------------------------------------------------------------------
# handles
# --------------------------------------------------------------------------


def _member(obj, name):
    """Probe whether `obj` offers a member, without calling it.

    A Studio-gated member comes back as a `None` attribute, so calling it raises
    `TypeError: 'NoneType' object is not callable` — which is indistinguishable
    from a bug in the probe unless the absence is reported explicitly.
    """
    attribute = getattr(obj, name, "<missing>")
    return {
        "present": not isinstance(attribute, str) and attribute is not None,
        "type": type(attribute).__name__,
    }


def _project(resolve):
    project = resolve.GetProjectManager().GetCurrentProject()
    if project is None:
        raise BridgeError("no project open")
    return project


def _pool(resolve):
    return _project(resolve).GetMediaPool()


def _current_timeline(resolve):
    """The current timeline, or None.

    `GetTimelineList` is not exposed on this build, so it cannot be used to
    enumerate; `GetTimelineByIndex` is. Getting this wrong makes every later
    timeline op report "NoneType is not callable", which looks like a gated API
    but is really a missing handle.
    """
    return _project(resolve).GetCurrentTimeline()


def _timeline(resolve, name=None):
    """A timeline by name, or the current one.

    Enumeration goes through `GetTimelineByIndex`, which is 1-based per
    `README.txt:164`. That is the only route on the free build, and it is why
    `timeline_list` works where `GetTimelineList` is gated.
    """
    if name is None:
        timeline = _current_timeline(resolve)
        if timeline is None:
            raise BridgeError("no current timeline")
        return timeline
    for candidate in _timelines(resolve):
        if candidate.GetName() == name:
            return candidate
    raise BridgeError("no timeline named %r" % (name,))


def _timelines(resolve):
    project = _project(resolve)
    found = []
    for index in range(1, project.GetTimelineCount() + 1):
        timeline = project.GetTimelineByIndex(index)
        if timeline is not None:
            found.append(timeline)
    return found


def _folder(resolve, path=None):
    """A media pool folder by `Master/A/B` path, or the current one.

    Resolve has no addressable folder id, so a name path is the only handle an
    agent can hold across calls. Depth is not special-cased; anything below root
    needs its own segment.
    """
    pool = _pool(resolve)
    if path is None:
        return pool.GetCurrentFolder() or pool.GetRootFolder()
    parts = [segment for segment in path.split("/") if segment and segment != "Master"]
    current = pool.GetRootFolder()
    for part in parts:
        match = None
        for child in _subfolders(current):
            if child.GetName() == part:
                match = child
                break
        if match is None:
            raise BridgeError("no bin named %r under %r" % (part, path))
        current = match
    return current


def _subfolders(folder):
    if folder is None:
        return []
    return folder.GetSubFolderList() or []


def _safe(obj, name, *args):
    """Call a member only if it is there.

    The API reference lists members the free build simply does not offer —
    `MediaPoolItem.GetNumberOfStreams` is one, and calling it raises
    `TypeError: 'NoneType' object is not callable`, which would take out a whole
    listing rather than one field.
    """
    member = getattr(obj, name, None)
    if not callable(member):
        return None
    try:
        return member(*args)
    except Exception:
        return None


def _clips_in(folder):
    return (folder.GetClipList() or []) if folder is not None else []


def _clip(resolve, ref, folder_path=None):
    """A media pool clip by name or 0-based index.

    Indices are positional and move when a bin is re-sorted, but names are
    deduplicated by Resolve, so both are offered and the agent picks. Falls back
    to a recursive search because a clip recorded against one bin is usually
    appended from another.
    """
    folder = _folder(resolve, folder_path)
    candidates = _clips_in(folder)
    if not candidates and folder_path is None:
        candidates = _all_clips(resolve)
    if isinstance(ref, bool) or ref is None:
        raise BridgeError("clip ref must be a name or an index, got %r" % (ref,))
    if isinstance(ref, int):
        if ref < 0 or ref >= len(candidates):
            raise BridgeError("clip index %d out of range (%d in bin)" % (ref, len(candidates)))
        return candidates[ref]
    for clip in candidates:
        if clip.GetName() == ref:
            return clip
    raise BridgeError("no clip named %r in the current bin" % (ref,))


def _all_clips(resolve):
    out = []

    def walk(folder):
        for clip in _clips_in(folder):
            out.append(clip)
        for child in _subfolders(folder):
            walk(child)

    walk(_pool(resolve).GetRootFolder())
    return out


def _item(resolve, ref):
    """A timeline item by `{track_type, track_index, item_index}`.

    `track_index` is 1-based and `item_index` is 0-based because that is what
    `GetItemListInTrack` returns (`README.txt:399`).
    """
    ref = ref or {}
    track_type = ref.get("track_type", "video")
    track_index = int(ref.get("track_index", 1))
    item_index = int(ref.get("item_index", 0))
    items = _timeline(resolve, ref.get("timeline")).GetItemListInTrack(track_type, track_index) or []
    if not items:
        raise BridgeError("no items on %s track %d" % (track_type, track_index))
    if item_index < 0 or item_index >= len(items):
        raise BridgeError(
            "item %d out of range (%d on %s track %d)" % (item_index, len(items), track_type, track_index)
        )
    return items[item_index]


def _items(resolve, ref):
    """Every item addressed by `ref`, for the delete-style ops.

    Accepts a single ref, a list of refs, or `{"track_type": .., "track_index":
    ..}` with no `item_index` meaning the whole track.
    """
    ref = ref or {}
    if isinstance(ref, list):
        return [_item(resolve, one) for one in ref]
    if ref.get("item_index") is not None:
        return [_item(resolve, ref)]
    track_type = ref.get("track_type", "video")
    track_index = int(ref.get("track_index", 1))
    return list(_timeline(resolve, ref.get("timeline")).GetItemListInTrack(track_type, track_index) or [])


def _const(resolve, name):
    """A `resolve.EXPORT_*` style constant.

    `EXPORT_NONE` is `0`, so a falsy check would file a real constant as
    missing — presence has to be tested against `None`.
    """
    value = getattr(resolve, name, None)
    if value is None:
        raise BridgeError("this build does not define %s" % (name,))
    return value


EXPORT_FORMATS = {
    "drt": "EXPORT_DRT",
    "otio": "EXPORT_OTIO",
    "edl": "EXPORT_EDL",
    "aaf": "EXPORT_AAF",
    "ale": "EXPORT_ALE",
    "ale_cdl": "EXPORT_ALE_CDL",
    "csv": "EXPORT_TEXT_CSV",
    "tab": "EXPORT_TEXT_TAB",
    "fcp7": "EXPORT_FCP_7_XML",
    # Measured: `EXPORT_FCPXML_1_10` returns True and writes a 0-byte file on
    # free 21.0.4.5, while `_1_8` writes real XML. The default therefore points
    # at the version that produces something; `fcpxml_1_10` stays reachable for
    # a build where it works.
    "fcpxml": "EXPORT_FCPXML_1_8",
    "fcpxml_1_8": "EXPORT_FCPXML_1_8",
    "fcpxml_1_9": "EXPORT_FCPXML_1_9",
    "fcpxml_1_10": "EXPORT_FCPXML_1_10",
}

# `README.txt:897-899`: exportSubtype is required for AAF and EDL and ignored
# for everything else.
EXPORT_SUBTYPES = {
    "none": "EXPORT_NONE",
    "aaf_new": "EXPORT_AAF_NEW",
    "aaf_existing": "EXPORT_AAF_EXISTING",
    "cdl": "EXPORT_CDL",
    "sdl": "EXPORT_SDL",
    "missing_clips": "EXPORT_MISSING_CLIPS",
}

TRACK_TYPES = ("video", "audio", "subtitle")


def _export_type(resolve, fmt):
    key = str(fmt or "drt").lower()
    if key not in EXPORT_FORMATS:
        raise BridgeError("unknown export format %r; known: %s" % (fmt, ", ".join(sorted(EXPORT_FORMATS))))
    return _const(resolve, EXPORT_FORMATS[key])


def _export_subtype(resolve, fmt, subtype):
    key = str(subtype or "none").lower()
    if key not in EXPORT_SUBTYPES:
        raise BridgeError("unknown export subtype %r" % (subtype,))
    if str(fmt).lower() == "edl" and key == "none":
        key = "cdl"
    return _const(resolve, EXPORT_SUBTYPES[key])


def _out(directory, name):
    """Join an export path. Resolve is given a POSIX-style path otherwise and
    a mixed separator is not worth debugging on the far side of an API call."""
    return os.path.join(directory, name)


def _verified(path, reported):
    """Confirm an export actually produced bytes.

    `Timeline.Export` returns True for formats this build does not really
    write. Measured on free 21.0.4.5: `EXPORT_FCPXML_1_10` returns True and
    leaves a 0-byte file, while `EXPORT_FCPXML_1_8` writes real XML from the
    same call. A return value is a promise; the file is the evidence, and an
    agent that trusts the return ships an empty deliver.
    """
    try:
        size = os.path.getsize(path)
    except OSError:
        size = -1
    return {"ok": bool(reported) and size > 0, "reported": bool(reported), "bytes": size}


def _render_settings(args):
    """Build the `SetRenderSettings` dict from the keys the client sent.

    Only keys the client actually passed are forwarded. Resolve rejects the
    whole dict on an unknown key, and a fixed default set would silently pin
    the operator's own delivery settings, so the bridge stays out of the way.
    """
    keys = (
        "SelectAllFrames", "MarkIn", "MarkOut", "TargetDir", "CustomName",
        "UniqueFilenameStyle", "ExportVideo", "ExportAudio", "FormatWidth",
        "FormatHeight", "FrameRate", "PixelAspectRatio", "VideoQuality",
        "AudioCodec", "AudioBitDepth", "AudioSampleRate", "ColorSpaceTag",
        "GammaTag", "ExportAlpha", "EncodingProfile", "MultiPassEncode",
        "AlphaMode", "NetworkOptimization", "ClipStartFrame",
        "TimelineStartTimecode", "ReplaceExistingFilesInPlace", "ExportSubtitle",
        "SubtitleFormat", "UseFullExtents", "AddFrameHandles", "DataBurnIn",
    )
    settings = {}
    for key in keys:
        if key in args and args[key] is not None:
            settings[key] = args[key]
    if "target_dir" in args and "TargetDir" not in settings:
        settings["TargetDir"] = args["target_dir"]
    if "name" in args and "CustomName" not in settings:
        settings["CustomName"] = args["name"]
    if not settings:
        raise BridgeError("render needs at least a target_dir or settings keys")
    return settings


# --------------------------------------------------------------------------
# meta
# --------------------------------------------------------------------------


@op("ping")
def _op_ping(args, resolve):
    return {"pong": True, "pid": os.getpid(), "page": resolve.GetCurrentPage(), "ops": len(OPS)}


@op("version")
def _op_version(args, resolve):
    return {
        "version": resolve.GetVersionString(),
        "product": resolve.GetProductName(),
        "build": os.path.basename(sys.executable) if sys.executable else None,
    }


@op("list_ops")
def _op_list_ops(args, resolve):
    """What this bridge can do.

    The op set is the contract, and an agent cannot see the Python file it
    ships with. This is one line of code and removes the need to hardcode the
    list anywhere else.
    """
    return {"ops": sorted(OPS), "count": len(OPS)}


@op("constants")
def _op_constants(args, resolve):
    """Which export constants this build actually defines.

    `EXPORT_*` grows and shrinks between releases, so a format the bridge maps
    by name may simply be absent. Reporting presence beats a wrong `AttributeError`.
    """
    found = {}
    for key, name in sorted(EXPORT_FORMATS.items()):
        value = getattr(resolve, name, None)
        found[key] = None if value is None else int(value)
    for key, name in sorted(EXPORT_SUBTYPES.items()):
        value = getattr(resolve, name, None)
        if value is not None:
            found["subtype:" + key] = int(value)
    return {"constants": found}


@op("set_page")
def _op_set_page(args, resolve):
    """Switch Resolve's page.

    `SetCurrentPage` is listed in the API reference but arrives as a `None`
    attribute on free 21.0.4.5 — another edition gate, and one that raises
    rather than returning False. Presence is checked first so the caller gets a
    verdict instead of a `TypeError`.
    """
    member = _member(resolve, "SetCurrentPage")
    if not member["present"]:
        return dict(member, ok=False, page=args.get("page", "edit"), reason="SetCurrentPage is not offered")
    page = args.get("page", "edit")
    return {"ok": bool(resolve.SetCurrentPage(page)), "page": page}


# --------------------------------------------------------------------------
# project
# --------------------------------------------------------------------------


@op("project")
def _op_project(args, resolve):
    project = _project(resolve)
    current = project.GetCurrentTimeline()
    return {
        "name": project.GetName(),
        "frame_rate": project.GetSetting("timelineFrameRate"),
        "sample_rate": project.GetSetting("timelineSampleRate"),
        "width": project.GetSetting("timelineResolutionWidth"),
        "height": project.GetSetting("timelineResolutionHeight"),
        "timeline": current.GetName() if current is not None else None,
        "timeline_count": project.GetTimelineCount(),
        "unique_id": project.GetUniqueId(),
    }


@op("set_frame_rate")
def _op_set_frame_rate(args, resolve):
    project = _project(resolve)
    value = args["value"]
    applied = project.SetSetting("timelineFrameRate", value)
    return {"ok": bool(applied), "read_back": project.GetSetting("timelineFrameRate")}


@op("set_setting")
def _op_set_setting(args, resolve):
    """Generic `SetSetting`.

    `set_frame_rate` is the common case and stays named for the agent; this
    covers the rest (`timelineSampleRate`, `superScale`, ...). Returns the
    read-back because a gated key accepts the call and writes nothing.
    """
    project = _project(resolve)
    key = args["key"]
    applied = project.SetSetting(key, args["value"])
    return {"ok": bool(applied), "key": key, "read_back": project.GetSetting(key)}


# --------------------------------------------------------------------------
# media pool
# --------------------------------------------------------------------------


@op("import")
def _op_import(args, resolve):
    """Import files into the current bin. One op, one round trip, N files.

    `paths` is a list because the bridge is single-threaded on Resolve's main
    scripting thread: a hundred clips cost one blocked UI frame instead of a
    hundred TCP handshakes.
    """
    pool = _pool(resolve)
    folder = _folder(resolve, args.get("folder"))
    paths = args.get("paths") or ([args["path"]] if args.get("path") else [])
    if not paths:
        raise BridgeError("import needs path or paths")
    pool.SetCurrentFolder(folder)
    items = pool.ImportMedia(paths) or []
    return {
        "imported": len(items),
        "names": [item.GetName() for item in items],
        "folder": folder.GetName(),
    }


@op("newbin")
def _op_newbin(args, resolve):
    """Create a bin, optionally nested under `parent`.

    Idempotent: Resolve's `AddSubFolder` does not reject a name it already
    holds, so calling it twice yields two bins with the same name and every
    later name-based lookup becomes ambiguous. Reusing the existing one keeps
    the bin tree addressable by name.
    """
    pool = _pool(resolve)
    parent = _folder(resolve, args.get("parent")) if args.get("parent") else pool.GetRootFolder()
    for child in _subfolders(parent):
        if child.GetName() == args["name"]:
            return {"ok": True, "name": args["name"], "reused": True, "nested": args.get("parent")}
    created = pool.AddSubFolder(parent, args["name"])
    return {"ok": created is not None, "name": args["name"], "reused": False, "nested": args.get("parent")}


@op("pool_use_bin")
def _op_pool_use_bin(args, resolve):
    """Point the current bin at one, and read the result back.

    `SetCurrentFolder` returns False on paths it accepted before, so the pool's
    own `GetCurrentFolder` is the verdict.
    """
    pool = _pool(resolve)
    folder = _folder(resolve, args.get("path"))
    pool.SetCurrentFolder(folder)
    current = _safe(pool, "GetCurrentFolder")
    name = current.GetName() if current is not None else None
    return {"ok": name == folder.GetName(), "path": args.get("path"), "current": name}


@op("pool_bins")
def _op_pool_bins(args, resolve):
    """The whole bin tree. Count and children alone do not say what exists."""
    out = []

    def walk(folder, path):
        clips = _clips_in(folder)
        children = _subfolders(folder)
        out.append({"path": path, "name": folder.GetName(), "clips": len(clips), "subfolders": len(children)})
        for child in children:
            walk(child, path + "/" + child.GetName())

    walk(_pool(resolve).GetRootFolder(), "Master")
    return {"bins": out, "count": len(out)}


@op("pool_clips")
def _op_pool_clips(args, resolve):
    """Clips in a bin, with the properties an agent needs to plan a cut."""
    folder = _folder(resolve, args.get("folder"))
    limit = int(args.get("limit", 200))
    out = []
    for clip in _clips_in(folder)[:limit]:
        out.append(
            {
                "name": clip.GetName(),
                "path": clip.GetClipProperty("File Path"),
                "start_frame": _int_or_none(clip.GetClipProperty("Start Frame")),
                "end_frame": _int_or_none(clip.GetClipProperty("End Frame")),
                "resolution": clip.GetClipProperty("Resolution"),
                "fps": clip.GetClipProperty("FPS"),
                "audio_codec": _safe(clip, "GetClipProperty", "Audio Codec"),
                "streams": _int_or_none(_safe(clip, "GetNumberOfStreams")),
            }
        )
    return {"folder": folder.GetName(), "clips": out, "count": len(out)}


@op("bin_delete")
def _op_bin_delete(args, resolve):
    """Delete a bin and everything in it.

    The capability probe creates bins on every run; without this the project
    accumulates them until name lookups go ambiguous.
    """
    pool = _pool(resolve)
    folder = _folder(resolve, args["path"])
    if folder.GetName() == "Master":
        raise BridgeError("refusing to delete the media pool root")
    return {"ok": bool(pool.DeleteFolders([folder])), "path": args["path"]}


@op("clip_get")
def _op_clip_get(args, resolve):
    clip = _clip(resolve, args.get("clip", 0), args.get("folder"))
    keys = args.get("keys")
    if not keys:
        return {"name": clip.GetName(), "properties": clip.GetClipProperty(), "metadata": clip.GetMetadata()}
    return {"name": clip.GetName(), "properties": {key: clip.GetClipProperty(key) for key in keys}}


@op("clip_set")
def _op_clip_set(args, resolve):
    clip = _clip(resolve, args.get("clip", 0), args.get("folder"))
    return {"ok": bool(clip.SetClipProperty(args["key"], args["value"])), "key": args["key"]}


@op("clip_set_metadata")
def _op_clip_set_metadata(args, resolve):
    clip = _clip(resolve, args.get("clip", 0), args.get("folder"))
    return {"ok": bool(clip.SetMetadata(args.get("metadata") or {args["key"]: args["value"]}))}


@op("clip_color")
def _op_clip_color(args, resolve):
    """Tag a clip in the pool. This is the cheapest shot-to-shot index an agent
    can leave behind for the next run."""
    clip = _clip(resolve, args.get("clip", 0), args.get("folder"))
    color = args.get("color")
    if color:
        applied = clip.SetClipColor(color)
    else:
        applied = clip.ClearClipColor()
    return {"ok": bool(applied), "color": clip.GetClipColor()}


@op("clip_delete")
def _op_clip_delete(args, resolve):
    pool = _pool(resolve)
    clips = [_clip(resolve, ref, args.get("folder")) for ref in _refs(args.get("clips"), args.get("clip", 0))]
    return {"ok": bool(pool.DeleteClips(clips)), "deleted": len(clips)}


@op("clip_move")
def _op_clip_move(args, resolve):
    pool = _pool(resolve)
    target = _folder(resolve, args["folder"])
    clips = [_clip(resolve, ref, args.get("from")) for ref in _refs(args.get("clips"), args.get("clip"))]
    pool.SetCurrentFolder(target)
    return {"ok": bool(pool.MoveClips(clips, target)), "moved": len(clips), "to": target.GetName()}


@op("clip_mark_in_out")
def _op_clip_mark_in_out(args, resolve):
    """Set or clear the pool-level in/out. This is the source range a later
    `append` reuses, so it is how a rough select turns into a cut."""
    clip = _clip(resolve, args.get("clip", 0), args.get("folder"))
    if args.get("clear"):
        applied = clip.ClearMarkInOut(args.get("type", "all"))
        return {"ok": bool(applied), "mark": clip.GetMarkInOut()}
    applied = clip.SetMarkInOut(args["in"], args["out"], args.get("type", "all"))
    return {"ok": bool(applied), "mark": clip.GetMarkInOut()}


def _refs(value, single):
    """Normalise a scalar-or-list argument into a list.

    Lets `append` and the delete ops accept one clip or many without the agent
    having to know which shape it is allowed to send.
    """
    if value is None:
        return [] if single is None else [single]
    if isinstance(value, list):
        return value
    return [value]


# --------------------------------------------------------------------------
# timeline
# --------------------------------------------------------------------------


@op("timeline_list")
def _op_timeline_list(args, resolve):
    """Every timeline in the project.

    `GetTimelineList` is absent on the free build, so this walks
    `GetTimelineByIndex` instead. Without it an agent can create a timeline but
    never return to one it made earlier.
    """
    out = []
    current = _current_timeline(resolve)
    current_name = current.GetName() if current is not None else None
    for index, timeline in enumerate(_timelines(resolve), start=1):
        out.append(
            {
                "index": index,
                "name": timeline.GetName(),
                "start_frame": _int_or_none(timeline.GetStartFrame()),
                "end_frame": _int_or_none(timeline.GetEndFrame()),
                # By name, not `is`: a Resolve handle is a proxy that rebuilds
                # itself per call, so identity comparison always says False.
                "current": timeline.GetName() == current_name,
            }
        )
    return {"timelines": out, "count": len(out)}


@op("timeline_use")
def _op_timeline_use(args, resolve):
    """Make a timeline current.

    `SetCurrentTimeline` is a prerequisite for `append` and for render jobs
    (`README.txt:166`), and creating a timeline does not select it, so without
    this op a second timeline is unreachable.

    Success is read back from the project, not from the call: selecting the
    timeline that is already current returns False while leaving the project in
    exactly the state the caller asked for.
    """
    target = _timeline(resolve, args.get("timeline"))
    _project(resolve).SetCurrentTimeline(target)
    current = _current_timeline(resolve)
    now = current.GetName() if current is not None else None
    return {"ok": now == target.GetName(), "timeline": now, "reported": True}


def _reuse_timeline(resolve, name, replace):
    """An existing timeline with this name, or None.

    Resolve answers a duplicate name with a **modal dialog**, not a return
    value. The bridge runs on Resolve's main scripting thread, so a dialog
    blocks the accept loop and freezes the UI until a human dismisses it — the
    one failure the client cannot time out of cleanly, because the port stays
    open and every later call queues behind it. So the name is checked here
    instead, and `replace` turns the collision into a delete-and-recreate.
    """
    for timeline in _timelines(resolve):
        if timeline.GetName() != name:
            continue
        if not replace:
            return timeline
        _pool(resolve).DeleteTimelines([timeline])
        return None
    return None


@op("create_timeline")
def _op_create_timeline(args, resolve):
    """Create a timeline and make it current.

    Reports success when a current timeline exists afterwards, not when the
    create call returned truthy: re-creating a name Resolve already holds is a
    normal agent action, and the question that matters is "can I get a handle".
    """
    project = _project(resolve)
    existing = _reuse_timeline(resolve, args["name"], args.get("replace", False))
    if existing is not None:
        project.SetCurrentTimeline(existing)
    else:
        created = _pool(resolve).CreateEmptyTimeline(args["name"])
        if created is not None:
            project.SetCurrentTimeline(created)
    return {"ok": _current_timeline(resolve) is not None, "name": args["name"], "reused": existing is not None}


@op("timeline_from_clips")
def _op_timeline_from_clips(args, resolve):
    """Create a timeline from media pool clips, optionally trimmed.

    `clips` entries accept `start`/`end`/`record`, which is the one place a
    trim can be expressed through the API: the documented item setters are
    read-only for extents, so a cut is made at insert time or imported.
    """
    pool = _pool(resolve)
    entries = _clip_specs(args.get("clips"))
    if not entries:
        # No list means every clip in the target bin, in bin order. Useful for
        # "wrap everything imported so far", and it is what the capability probe
        # runs when it has nothing to be precise about. The indices are the
        # target bin's, because that is what `_clip` will look them up in.
        entries = [{"clip": index} for index in range(len(_clips_in(_folder(resolve, args.get("folder")))))]
    specs = []
    for entry in entries:
        spec = {"mediaPoolItem": _clip(resolve, entry["clip"], args.get("folder"))}
        for key in ("start", "end", "record"):
            if entry.get(key) is not None:
                spec[{"start": "startFrame", "end": "endFrame", "record": "recordFrame"}[key]] = entry[key]
        specs.append(spec)
    if not specs:
        raise BridgeError("no media in the pool to build a timeline from")
    # Reused or replaced rather than attempted: a duplicate name raises a modal
    # dialog that blocks this thread. See `_reuse_timeline`.
    existing = _reuse_timeline(resolve, args["name"], args.get("replace", False))
    if existing is not None:
        return {"ok": True, "name": args["name"], "clips": 0, "reused": True}
    created = pool.CreateTimelineFromClips(args["name"], specs)
    if created is not None:
        _project(resolve).SetCurrentTimeline(created)
    return {"ok": created is not None, "name": args.get("name"), "clips": len(specs), "reused": False}


@op("append")
def _op_append(args, resolve):
    """Append clips to the current timeline — the core assembly op.

    This is `resolve.append_clip` from `manifest.toml`, which was promised
    before it existed. Each entry may carry `start`/`end` (source in/out),
    `track` (1-based) and `record` (timeline frame), plus `media` (1 video only,
    2 audio only) so a two-sys track can be laid down in one call.
    """
    pool = _pool(resolve)
    specs = []
    for entry in _clip_specs(args.get("clips")):
        spec = {"mediaPoolItem": _clip(resolve, entry["clip"], args.get("folder"))}
        for key in ("start", "end", "record"):
            if entry.get(key) is not None:
                spec[{"start": "startFrame", "end": "endFrame", "record": "recordFrame"}[key]] = entry[key]
        if entry.get("track") is not None:
            spec["trackIndex"] = int(entry["track"])
        if entry.get("media") is not None:
            spec["mediaType"] = int(entry["media"])
        specs.append(spec)
    if not specs:
        raise BridgeError("clips must name at least one media pool clip")
    items = pool.AppendToTimeline(specs) or []
    return {"appended": len(items), "names": [item.GetName() for item in items]}


@op("timeline_info")
def _op_timeline_info(args, resolve):
    timeline = _timeline(resolve, args.get("timeline"))
    return {
        "name": timeline.GetName(),
        "start_frame": _int_or_none(timeline.GetStartFrame()),
        "end_frame": _int_or_none(timeline.GetEndFrame()),
        "start_timecode": timeline.GetStartTimecode(),
        "current_timecode": timeline.GetCurrentTimecode(),
        "video_tracks": timeline.GetTrackCount("video"),
        "audio_tracks": timeline.GetTrackCount("audio"),
        "mark_in_out": timeline.GetMarkInOut(),
    }


@op("timeline_set")
def _op_timeline_set(args, resolve):
    timeline = _timeline(resolve, args.get("timeline"))
    applied = timeline.SetSetting(args["key"], args["value"])
    return {"ok": bool(applied), "key": args["key"], "read_back": timeline.GetSetting(args["key"])}


@op("timeline_rename")
def _op_timeline_rename(args, resolve):
    timeline = _timeline(resolve, args.get("timeline"))
    return {"ok": bool(timeline.SetName(args["to"])), "name": args["to"]}


@op("timeline_duplicate")
def _op_timeline_duplicate(args, resolve):
    timeline = _timeline(resolve, args.get("timeline"))
    created = timeline.DuplicateTimeline(args.get("to"))
    return {"ok": created is not None, "name": args.get("to")}


@op("timeline_delete")
def _op_timeline_delete(args, resolve):
    pool = _pool(resolve)
    targets = [_timeline(resolve, name) for name in _refs(args.get("names"), args.get("timeline"))]
    return {"ok": bool(pool.DeleteTimelines(targets)), "deleted": len(targets)}


@op("timeline_export")
def _op_timeline_export(args, resolve):
    """Write a timeline to an interchange file.

    Reachable as a real op rather than only through the capability probe, which
    also starts a render. Pulling a timeline out is the half of a two-way
    handoff that the probe made awkward.

    The reply reports the file's real size, not just what `Export` said — see
    [`_verified`].
    """
    timeline = _timeline(resolve, args.get("timeline"))
    fmt = str(args.get("format", "drt")).lower()
    export_type = _export_type(resolve, fmt)
    # AAF is the one format that refuses `EXPORT_NONE`; without a real subtype
    # it returns False. Measured, not documented as fatal.
    subtype_name = args.get("subtype") or ("aaf_new" if fmt == "aaf" else "none")
    subtype = _export_subtype(resolve, fmt, subtype_name)
    state = _verified(args["path"], timeline.Export(args["path"], export_type, subtype))
    return dict(state, path=args["path"], format=fmt, subtype=subtype_name)


@op("timeline_import")
def _op_timeline_import(args, resolve):
    """Build a timeline from an interchange file, and make it current.

    This is the trim and transition lane. The documented item setters expose
    `GetLeftOffset`/`GetRightOffset` but no way to write extents, and there is no
    transition API at all — so a precise cut is expressed as an interchange
    document and loaded here. `source_clips_path` relinks media that moved.
    """
    pool = _pool(resolve)
    options = {}
    if args.get("name"):
        options["timelineName"] = args["name"]
    if args.get("source_clips_path"):
        options["sourceClipsPath"] = args["source_clips_path"]
    created = pool.ImportTimelineFromFile(args["path"], options)
    if created is None:
        raise BridgeError("Resolve refused %r" % (args["path"],))
    _project(resolve).SetCurrentTimeline(created)
    return {"ok": True, "name": created.GetName(), "start_frame": _int_or_none(created.GetStartFrame()),
            "end_frame": _int_or_none(created.GetEndFrame())}


@op("timeline_detect_cuts")
def _op_timeline_detect_cuts(args, resolve):
    """Scene-detect the timeline. Automatic shot boundaries are what turns a
    pile of clips into an editable cut list."""
    timeline = _timeline(resolve, args.get("timeline"))
    return {"ok": bool(timeline.DetectSceneCuts())}


@op("mark_in_out")
def _op_mark_in_out(args, resolve):
    timeline = _timeline(resolve, args.get("timeline"))
    if args.get("clear"):
        applied = timeline.ClearMarkInOut(args.get("type", "all"))
    else:
        applied = timeline.SetMarkInOut(args["in"], args["out"], args.get("type", "all"))
    return {"ok": bool(applied), "mark": timeline.GetMarkInOut()}


@op("timecode")
def _op_timecode(args, resolve):
    """Read or move the playhead.

    `SelectTime` and `UIManager` are gated, but `SetCurrentTimecode` is not, and
    markers and stills need a position to land on.
    """
    timeline = _timeline(resolve, args.get("timeline"))
    if args.get("timecode"):
        applied = timeline.SetCurrentTimecode(args["timecode"])
    else:
        applied = True
    return {"ok": bool(applied), "timecode": timeline.GetCurrentTimecode()}


# --------------------------------------------------------------------------
# tracks
# --------------------------------------------------------------------------


@op("track_list")
def _op_track_list(args, resolve):
    timeline = _timeline(resolve, args.get("timeline"))
    out = []
    for track_type in TRACK_TYPES:
        try:
            count = timeline.GetTrackCount(track_type)
        except Exception:
            count = 0
        for index in range(1, (count or 0) + 1):
            out.append(
                {
                    "track_type": track_type,
                    "index": index,
                    "name": timeline.GetTrackName(track_type, index),
                    "subtype": timeline.GetTrackSubType(track_type, index),
                    "enabled": bool(timeline.GetIsTrackEnabled(track_type, index)),
                    "locked": bool(timeline.GetIsTrackLocked(track_type, index)),
                    "items": len(timeline.GetItemListInTrack(track_type, index) or []),
                }
            )
    return {"tracks": out, "count": len(out)}


@op("track_add")
def _op_track_add(args, resolve):
    """Add a track. No audio track means no programme with sound, so this is
    not optional for a real cut."""
    timeline = _timeline(resolve, args.get("timeline"))
    track_type = args.get("type", "video")
    if track_type not in TRACK_TYPES:
        raise BridgeError("track type must be one of %s" % (", ".join(TRACK_TYPES),))
    if track_type == "audio":
        options = {"audioType": args.get("subtype", "stereo")}
        if args.get("index") is not None:
            options["index"] = int(args["index"])
        applied = timeline.AddTrack(track_type, options)
    else:
        applied = timeline.AddTrack(track_type)
    return {"ok": bool(applied), "type": track_type, "count": timeline.GetTrackCount(track_type)}


@op("track_delete")
def _op_track_delete(args, resolve):
    timeline = _timeline(resolve, args.get("timeline"))
    track_type = args.get("type", "video")
    return {"ok": bool(timeline.DeleteTrack(track_type, int(args["index"])))}


@op("track_set")
def _op_track_set(args, resolve):
    """Name, enable or lock a track."""
    timeline = _timeline(resolve, args.get("timeline"))
    track_type = args.get("type", "video")
    index = int(args["index"])
    changed = []
    if args.get("name") is not None:
        changed.append(("name", bool(timeline.SetTrackName(track_type, index, args["name"]))))
    if args.get("enabled") is not None:
        changed.append(("enabled", bool(timeline.SetTrackEnable(track_type, index, bool(args["enabled"])))))
    if args.get("locked") is not None:
        changed.append(("locked", bool(timeline.SetTrackLock(track_type, index, bool(args["locked"])))))
    if not changed:
        raise BridgeError("set name, enabled or locked")
    return {"changed": dict(changed), "name": timeline.GetTrackName(track_type, index)}


# --------------------------------------------------------------------------
# timeline items
# --------------------------------------------------------------------------


@op("items")
def _op_items(args, resolve):
    """Enumerate a track's items. Nothing else can be addressed without this."""
    timeline = _timeline(resolve, args.get("timeline"))
    track_type = args.get("track_type", "video")
    out = []
    for track_index in range(1, (timeline.GetTrackCount(track_type) or 0) + 1):
        for item_index, item in enumerate(timeline.GetItemListInTrack(track_type, track_index) or []):
            out.append(_item_summary(item, track_type, track_index, item_index))
    return {"items": out, "count": len(out)}


def _item_summary(item, track_type, track_index, item_index):
    # The media path is what an interchange document has to point at, so it
    # travels with the extents: without it a handoff cannot be written.
    media = None
    try:
        source = item.GetMediaPoolItem()
        media = source.GetClipProperty("File Path") if source is not None else None
    except Exception:
        media = None
    return {
        "ref": {"track_type": track_type, "track_index": track_index, "item_index": item_index},
        "name": item.GetName(),
        "media": media,
        "start": _int_or_none(item.GetStart()),
        "end": _int_or_none(item.GetEnd()),
        "duration": _int_or_none(item.GetDuration()),
        "source_start": _int_or_none(item.GetSourceStartFrame()),
        "source_end": _int_or_none(item.GetSourceEndFrame()),
        "left_offset": _int_or_none(item.GetLeftOffset()),
        "right_offset": _int_or_none(item.GetRightOffset()),
        "color": item.GetClipColor(),
        "enabled": bool(item.GetClipEnabled()),
    }


@op("item_get")
def _op_item_get(args, resolve):
    item = _item(resolve, args.get("ref"))
    keys = args.get("keys")
    properties = item.GetProperty() if not keys else {key: item.GetProperty(key) for key in keys}
    return {"name": item.GetName(), "properties": properties}


@op("item_set")
def _op_item_set(args, resolve):
    """Write one item property.

    Generic on purpose: `README.txt:916-1010` documents one key table shared by
    transform, cropping, composite, retime and scaling, so a per-property op
    would be fifty wrappers around this call.
    """
    item = _item(resolve, args.get("ref"))
    applied = item.SetProperty(args["key"], args["value"])
    return {"ok": bool(applied), "key": args["key"], "read_back": item.GetProperty(args["key"])}


@op("item_set_many")
def _op_item_set_many(args, resolve):
    """Write several properties on several items in one round trip."""
    out = []
    for ref in _item_refs(args.get("items")):
        item = _item(resolve, ref)
        applied = {}
        for key, value in (args.get("props") or {}).items():
            applied[key] = {"ok": bool(item.SetProperty(key, value)), "read_back": item.GetProperty(key)}
        out.append({"ref": ref, "name": item.GetName(), "applied": applied})
    return {"items": out, "count": len(out)}


def _item_refs(value):
    if value is None:
        return [{}]
    return value if isinstance(value, list) else [value]


@op("item_rename")
def _op_item_rename(args, resolve):
    item = _item(resolve, args.get("ref"))
    return {"ok": bool(item.SetName(args["name"])), "name": args["name"]}


@op("item_delete")
def _op_item_delete(args, resolve):
    """Remove items. `ripple` closes the gap left behind."""
    timeline = _timeline(resolve, (args.get("ref") or {}).get("timeline"))
    items = _items(resolve, args.get("ref"))
    if not items:
        raise BridgeError("nothing matched to delete")
    applied = timeline.DeleteClips(items, bool(args.get("ripple", False)))
    return {"ok": bool(applied), "deleted": len(items), "ripple": bool(args.get("ripple", False))}


@op("item_color")
def _op_item_color(args, resolve):
    item = _item(resolve, args.get("ref"))
    color = args.get("color")
    applied = item.SetClipColor(color) if color else item.ClearClipColor()
    return {"ok": bool(applied), "color": item.GetClipColor()}


@op("item_link")
def _op_item_link(args, resolve):
    """Link or unlink A/V across a set of items."""
    timeline = _timeline(resolve, (args.get("ref") or {}).get("timeline"))
    items = _items(resolve, args.get("ref"))
    applied = timeline.SetClipsLinked(items, bool(args.get("linked", True)))
    return {"ok": bool(applied), "items": len(items)}


@op("item_fusion")
def _op_item_fusion(args, resolve):
    """List, add, import, export or delete an item's Fusion compositions.

    `resolve.Fusion()` is available on the free build (measured) and composition
    import takes a `.comp` file, so compositing is reachable without the Color
    API that is gated. The deeper Fusion tool graph is not documented in the
    Resolve API reference, so this stops at the comp boundary on purpose.
    """
    item = _item(resolve, args.get("ref"))
    action = args.get("action", "list")
    if action == "list":
        return {"count": item.GetFusionCompCount(),
                "names": [item.GetFusionCompByIndex(i + 1).GetAttrs().get("TOOLS_Name", "?")
                          for i in range(item.GetFusionCompCount())]}
    if action == "add":
        comp = item.AddFusionComp()
        return {"ok": comp is not None, "name": comp.GetAttrs().get("TOOLS_Name") if comp else None}
    if action == "import":
        comp = item.ImportFusionComp(args["path"])
        return {"ok": comp is not None}
    if action == "export":
        return {"ok": bool(item.ExportFusionComp(args["path"], int(args.get("comp", 1))))}
    if action == "delete":
        return {"ok": bool(item.DeleteFusionCompByName(args["name"]))}
    raise BridgeError("unknown item_fusion action %r" % (action,))


# --------------------------------------------------------------------------
# color
# --------------------------------------------------------------------------


@op("color_graph")
def _op_color_graph(args, resolve):
    """Read an item's colour node stack.

    `Timeline.SetLUT` and `Timeline.SetCDL` are absent on the free build, but
    `TimelineItem.GetNodeGraph` and `Graph.SetLUT` are not. Colour is therefore
    reachable one level down from where the probe stopped looking.
    """
    item = _item(resolve, args.get("ref"))
    graph = item.GetNodeGraph(int(args.get("layer", 1)))
    nodes = []
    for index in range(1, graph.GetNumNodes() + 1):
        nodes.append(
            {
                "index": index,
                "label": graph.GetNodeLabel(index),
                "lut": graph.GetLUT(index),
                "tools": graph.GetToolsInNode(index),
            }
        )
    return {"nodes": nodes, "count": len(nodes)}


@op("color_node")
def _op_color_node(args, resolve):
    """Enable, disable or re-cache one node."""
    item = _item(resolve, args.get("ref"))
    graph = item.GetNodeGraph(int(args.get("layer", 1)))
    index = int(args["node"])
    if args.get("enabled") is not None:
        return {"ok": bool(graph.SetNodeEnabled(index, bool(args["enabled"])))}
    if args.get("cache") is not None:
        return {"ok": bool(graph.SetNodeCacheMode(index, int(args["cache"])))}
    raise BridgeError("set enabled or cache")


@op("color_lut")
def _op_color_lut(args, resolve):
    """Attach a LUT to a node.

    `Project.RefreshLUTList` runs first because `SetLUT` only accepts a LUT the
    project already knows about (`README.txt:586-588`); without the refresh a
    freshly generated `.cube` fails with no explanation.
    """
    project = _project(resolve)
    item = _item(resolve, args.get("ref"))
    project.RefreshLUTList()
    graph = item.GetNodeGraph(int(args.get("layer", 1)))
    applied = graph.SetLUT(int(args["node"]), args["path"])
    return {"ok": bool(applied), "lut": graph.GetLUT(int(args["node"]))}


@op("color_cdl")
def _op_color_cdl(args, resolve):
    """Apply a CDL slope/offset/power/saturation to a node.

    The map form is Blackmagic's (`README.txt:521-522`): values are space
    separated triples and `NodeIndex` is 1-based.
    """
    item = _item(resolve, args.get("ref"))
    grade = {"NodeIndex": str(args.get("node", 1))}
    for key in ("slope", "offset", "power", "saturation"):
        if args.get(key) is not None:
            grade[key.capitalize() if key != "saturation" else "Saturation"] = args[key]
    applied = item.SetCDL(grade)
    return {"ok": bool(applied), "grade": grade}


@op("color_reset")
def _op_color_reset(args, resolve):
    item = _item(resolve, args.get("ref"))
    return {"ok": bool(item.GetNodeGraph(int(args.get("layer", 1))).ResetAllGrades())}


@op("color_groups")
def _op_color_groups(args, resolve):
    """List or create clip groups. A group is how one grade covers a whole
    scene, so an agent needs it before grading is worth anything."""
    project = _project(resolve)
    action = args.get("action", "list")
    if action == "list":
        return {"groups": [group.GetName() for group in project.GetColorGroupsList()]}
    if action == "add":
        group = project.AddColorGroup(args["name"])
        return {"ok": group is not None, "name": args.get("name")}
    raise BridgeError("unknown color_groups action %r" % (action,))


# --------------------------------------------------------------------------
# markers
# --------------------------------------------------------------------------


@op("add_marker")
def _op_add_marker(args, resolve):
    """Add a timeline marker.

    All six parameters are accepted. The earlier version hardcoded the colour,
    note and duration, which meant an agent could not use the colour convention
    (blue chapter, purple shot) that makes a timeline readable to a human.
    """
    timeline = _timeline(resolve, args.get("timeline"))
    applied = timeline.AddMarker(
        int(args.get("frame", 1)),
        args.get("color", "Green"),
        args.get("name", "WindMarker"),
        args.get("note", ""),
        int(args.get("duration", 1)),
        args.get("key", ""),
    )
    return {"ok": bool(applied), "frame": args.get("frame", 1)}


@op("marker_list")
def _op_marker_list(args, resolve):
    """Every marker on a timeline. Marker custom data is invisible in the UI,
    which makes it the one place an agent can stash its own bookkeeping."""
    timeline = _timeline(resolve, args.get("timeline"))
    return {"markers": [{"frame": frame, "note": info.get("note", "")} for frame, info in (timeline.GetMarkers() or {}).items()]}


@op("marker_delete")
def _op_marker_delete(args, resolve):
    timeline = _timeline(resolve, args.get("timeline"))
    if args.get("frame") is not None:
        return {"ok": bool(timeline.DeleteMarkerAtFrame(int(args["frame"])))}
    if args.get("key"):
        return {"ok": bool(timeline.DeleteMarkerByCustomData(args["key"]))}
    return {"ok": bool(timeline.DeleteMarkersByColor(args.get("color", "All")))}


@op("item_marker_list")
def _op_item_marker_list(args, resolve):
    item = _item(resolve, args.get("ref"))
    return {"markers": [{"frame": frame, "note": info.get("note", "")} for frame, info in (item.GetMarkers() or {}).items()]}


# --------------------------------------------------------------------------
# render and deliver
# --------------------------------------------------------------------------


@op("render_formats")
def _op_render_formats(args, resolve):
    """What this install can actually encode.

    Codec availability is a property of the machine's licences and hardware, so
    asking beats assuming: an agent that offers an H.265 deliver on a machine
    without it will fail at the last step instead of the first.
    """
    project = _project(resolve)
    formats = project.GetRenderFormats() or {}
    out = {"formats": formats, "current": project.GetCurrentRenderFormatAndCodec()}
    codec_for = args.get("format") or out["current"].get("format")
    if codec_for and codec_for in formats:
        out["codecs"] = project.GetRenderCodecs(codec_for)
        out["resolutions"] = project.GetRenderResolutions(codec_for, None)
    return out


@op("render_set_format")
def _op_render_set_format(args, resolve):
    project = _project(resolve)
    applied = project.SetCurrentRenderFormatAndCodec(args["format"], args.get("codec"))
    return {"ok": bool(applied), "current": project.GetCurrentRenderFormatAndCodec()}


@op("render_settings")
def _op_render_settings(args, resolve):
    """Write render settings without queueing anything."""
    applied = _project(resolve).SetRenderSettings(_render_settings(args))
    return {"ok": bool(applied), "settings": _render_settings(args)}


@op("render_presets")
def _op_render_presets(args, resolve):
    """Quick Export presets, and the full preset list.

    Quick Export is the short path: one call renders the active timeline with a
    named preset, so a preview does not need a job queue at all.
    """
    project = _project(resolve)
    return {"quick": project.GetQuickExportRenderPresets() or [], "presets": project.GetRenderPresetList() or []}


@op("render_quick")
def _op_render_quick(args, resolve):
    """Render the active timeline through a Quick Export preset, synchronously.

    Returns the finished status dict. This blocks until the render is done, so
    it is the right call for a short deliver and the wrong one for a feature.
    """
    params = {}
    for key in ("TargetDir", "CustomName", "VideoQuality"):
        if args.get(key) is not None:
            params[key] = args[key]
    if args.get("target_dir"):
        params["TargetDir"] = args["target_dir"]
    if args.get("name"):
        params["CustomName"] = args["name"]
    return {"result": _project(resolve).RenderWithQuickExport(args["preset"], params)}


@op("render_start")
def _op_render_start(args, resolve):
    """Queue and start a render. This is `resolve.render` from the manifest.

    Returns the job id so the caller can poll `render_status`; a job started
    without its id cannot be checked or cancelled.
    """
    project = _project(resolve)
    settings = _render_settings(args)
    if not project.SetRenderSettings(settings):
        return {"ok": False, "stage": "set_render_settings", "settings": settings}
    job_id = project.AddRenderJob()
    if not job_id:
        return {"ok": False, "stage": "add_render_job"}
    started = project.StartRendering([job_id])
    return {"ok": bool(started), "job_id": job_id, "started": bool(started), "settings": settings}


@op("render_jobs")
def _op_render_jobs(args, resolve):
    return {"jobs": _project(resolve).GetRenderJobList() or []}


@op("render_status")
def _op_render_status(args, resolve):
    project = _project(resolve)
    return {
        "in_progress": bool(project.IsRenderingInProgress()),
        "status": project.GetRenderJobStatus(args["job_id"]) if args.get("job_id") else None,
    }


@op("render_stop")
def _op_render_stop(args, resolve):
    _project(resolve).StopRendering()
    return {"stopped": True}


@op("render_delete")
def _op_render_delete(args, resolve):
    project = _project(resolve)
    if args.get("all"):
        return {"ok": bool(project.DeleteAllRenderJobs())}
    return {"ok": bool(project.DeleteRenderJob(args["job_id"]))}


@op("still_export")
def _op_still_export(args, resolve):
    """Export the frame under the playhead as a still.

    Cheaper than a render when the question is "what does this look like".
    """
    applied = _project(resolve).ExportCurrentFrameAsStill(args["path"])
    return {"ok": bool(applied), "path": args["path"]}


@op("quit")
def _op_quit(args, resolve):
    return {"bye": True}


# --------------------------------------------------------------------------
# capability probe
# --------------------------------------------------------------------------

# Non-mutating reads. Every entry must be safe to call on a project an operator
# is working in.
READ_OPS = [
    ("resolve.version", lambda r: r.GetVersionString()),
    ("resolve.product_name", lambda r: r.GetProductName()),
    ("resolve.current_page", lambda r: r.GetCurrentPage()),
    ("project.name", lambda r: _project(r).GetName()),
    ("project.frame_rate", lambda r: _project(r).GetSetting("timelineFrameRate")),
    ("project.timeline_count", lambda r: _project(r).GetTimelineCount()),
    ("timeline.list", lambda r: _op_timeline_list({}, r)),
    ("resolve.fusion", lambda r: bool(r.Fusion())),
    ("mediapool.root_folder", lambda r: bool(_pool(r).GetRootFolder())),
    ("mediapool.bins", lambda r: _op_pool_bins({}, r)),
    # Member-presence probes, kept separate from call probes on purpose.
    ("resolve.ui_manager", lambda r: _member(r, "UIManager")),
    ("resolve.get_gallery", lambda r: _member(r, "GetGallery")),
    ("resolve.get_media_storage", lambda r: _member(r, "GetMediaStorage")),
    ("project.get_timeline_list", lambda r: _member(_project(r), "GetTimelineList")),
    ("project.get_timeline_by_index", lambda r: _member(_project(r), "GetTimelineByIndex")),
    ("project.render_with_quick_export", lambda r: _member(_project(r), "RenderWithQuickExport")),
    # A fresh project has no timeline, and a presence probe on a missing handle
    # would otherwise raise and be filed as a hard failure rather than as
    # "nothing to probe yet".
    ("timeline.get_track_count", lambda r: _member_or_no_timeline(r, "GetTrackCount")),
    ("timeline.item_get_property", lambda r: _member_or_no_timeline(r, "GetItemListInTrack")),
]


def _member_or_no_timeline(resolve, name):
    timeline = _current_timeline(resolve)
    if timeline is None:
        return {"present": False, "type": "NoTimeline"}
    return _member(timeline, name)

# Mutating ops. Each must be confined to a probe bin, a probe timeline, or a
# file under `export_dir`; they run against whatever project is open.
WRITE_OPS = [
    ("project.set_frame_rate", lambda r, a: _project(r).SetSetting("timelineFrameRate", a["value"])),
    ("mediapool.add_subfolder", lambda r, a: bool(_pool(r).AddSubFolder(_pool(r).GetRootFolder(), a["name"]))),
    ("mediapool.import_media", lambda r, a: _op_import({"paths": [a["path"]], "folder": a.get("folder")}, r)),
    ("mediapool.create_empty_timeline", lambda r, a: _op_create_timeline({"name": a["name"], "replace": True}, r)),
    ("mediapool.create_timeline_from_clips", lambda r, a: _op_timeline_from_clips({"name": a["name"],
                                                                                   "replace": True,
                                                                                   "folder": a.get("folder")}, r)),
    ("timeline.append", lambda r, a: _op_append({"clips": [0], "folder": a.get("folder")}, r)),
    # Cleared first: Resolve refuses a second marker on a frame that already
    # has one, so without this the probe passes once and fails on every rerun.
    ("timeline.delete_marker", lambda r, a: _op_marker_delete({"frame": 1}, r)),
    ("timeline.add_marker", lambda r, a: _op_add_marker({"frame": 1, "key": a["key"]}, r)),
    ("timeline.set_current", lambda r, a: bool(_project(r).SetCurrentTimeline(_timeline(r)))),
    ("track.add_video", lambda r, a: _op_track_add({"type": "video"}, r)),
    ("track.add_audio", lambda r, a: _op_track_add({"type": "audio"}, r)),
    ("timeline.detect_scene_cuts", lambda r, a: _op_timeline_detect_cuts({}, r)),
    ("timeline.export_drt", lambda r, a: _op_timeline_export({"path": _out(a["dir"], "probe.drt"), "format": "drt"}, r)),
    ("timeline.export_otio", lambda r, a: _op_timeline_export({"path": _out(a["dir"], "probe.otio"), "format": "otio"}, r)),
    ("timeline.export_edl", lambda r, a: _op_timeline_export({"path": _out(a["dir"], "probe.edl"), "format": "edl"}, r)),
    ("timeline.export_aaf", lambda r, a: _op_timeline_export({"path": _out(a["dir"], "probe.aaf"), "format": "aaf"}, r)),
    ("timeline.item_set_property", lambda r, a: _op_item_set({"ref": {"track_type": "video", "track_index": 1, "item_index": 0},
                                                            "key": "Pan", "value": 0.5}, r)),
    ("timeline.item_cdl", lambda r, a: _op_color_cdl({"ref": {"track_type": "video", "track_index": 1, "item_index": 0},
                                                      "slope": "0.5 0.4 0.2", "offset": "0.4 0.3 0.2",
                                                      "power": "0.6 0.7 0.8", "saturation": "0.65"}, r)),
    ("timeline.item_node_graph", lambda r, a: _op_color_graph({"ref": {"track_type": "video", "track_index": 1, "item_index": 0}}, r)),
    ("timeline.item_fusion_comp", lambda r, a: _op_item_fusion({"ref": {"track_type": "video", "track_index": 1, "item_index": 0},
                                                                "action": "add"}, r)),
    # Imported last of the timeline work: it creates a new timeline and makes it
    # current, so running it earlier would point every later item op at a
    # timeline this probe has not built anything in.
    # EDL, not OTIO: measured, Resolve loads the EDL it just exported and
    # refuses the OTIO. This is the only interchange import that works here.
    ("timeline.import_edl", lambda r, a: _op_timeline_import({"path": _out(a["dir"], "probe.edl"), "name": "WindProbeImported"}, r)),
    ("timeline.import_otio", lambda r, a: _op_timeline_import({"path": _out(a["dir"], "probe.otio"), "name": "WindProbeOtio"}, r)),
    ("project.render_formats", lambda r, a: _op_render_formats({}, r)),
    # The only render lane that works on free: `SetRenderSettings` refuses
    # every dict, so `AddRenderJob` can never be reached. This really renders,
    # because a presence check would call the one working path a guess.
    ("project.render_quick_export", lambda r, a: _op_render_quick(
        {"preset": (_project(r).GetQuickExportRenderPresets() or [None])[0],
         "target_dir": a["dir"], "name": "WindProbeQuick"}, r)),
    # `render_start` cannot work on this build, so the probe calls the settings
    # step alone: the stage is the finding, and skipping it would leave
    # "AddRenderJob is gated" as the only explanation when the truth is that
    # nothing was ever queued.
    ("project.set_render_settings", lambda r, a: _op_render_settings({"target_dir": a["dir"], "name": "WindProbe",
                                                                    "SelectAllFrames": True}, r)),
    ("project.add_render_job", lambda r, a: _op_render_start({"target_dir": a["dir"], "name": "WindProbe"}, r)),
]

# Suspected edition gates. Listed apart from the rest because "returns falsy"
# and "raises" mean different things here: a gated function usually returns
# None/False rather than erroring, which is what makes it easy to misreport as
# a bug.
STUDIO_SUSPECTS = [
    ("timeline.set_cdl", lambda r, a: bool(_timeline(r).SetCDL({}))),
    ("timeline.set_lut", lambda r, a: bool(_timeline(r).SetLUT(1, r.defaultCurve("Linear")))),
    ("project.set_color_science", lambda r, a: bool(_project(r).SetSetting("colorScienceMode", a["value"]))),
    ("project.set_gpu_processing", lambda r, a: bool(_project(r).SetSetting("gpuProcessingMode", a["value"]))),
]


def _run_matrix(resolve, table, needs_args):
    out = []
    for name, fn in table:
        try:
            value = fn(resolve, needs_args.get(name, {})) if needs_args is not None else fn(resolve)
            if isinstance(value, (str, int, float, bool, list, dict)) or value is None:
                out.append({"op": name, "reached": True, "value": value})
            else:
                # A live API object: reachable, but not serialisable.
                out.append({"op": name, "reached": True, "value": "<object>"})
        except Exception as error:
            out.append(
                {
                    "op": name,
                    "reached": False,
                    "error": "%s: %s" % (type(error).__name__, error),
                }
            )
    return out


@op("capabilities")
def _op_capabilities(args, resolve):
    """Run the capability matrix against this install.

    Every entry in `write` mutates a project: it creates bins, timelines, tracks
    and a render job. Point it at a project you are willing to have altered —
    that is why the `media_path` and `export_dir` arguments exist and why the
    op is opt-out.
    """
    matrix = {"read": _run_matrix(resolve, READ_OPS, None)}
    if args.get("write", True):
        directory = args.get("export_dir") or os.environ.get("TEMP", "/tmp")
        bin_path = "Master/" + args.get("bin_name", "WindProbe")
        shared = {"dir": directory, "folder": bin_path}
        write_args = {
            "project.set_frame_rate": {"value": args.get("frame_rate", "24")},
            "mediapool.add_subfolder": {"name": args.get("bin_name", "WindProbe")},
            "mediapool.import_media": {"path": args.get("media_path") or "", "folder": bin_path},
            "mediapool.create_empty_timeline": {"name": args.get("timeline_name", "WindProbeTL")},
            "mediapool.create_timeline_from_clips": {"name": args.get("timeline_name", "WindProbeTL") + "2",
                                                      "folder": bin_path},
            "timeline.append": {"clips": [0], "folder": bin_path},
            "timeline.add_marker": {"key": "wind-probe"},
            "timeline.export_drt": shared,
            "timeline.export_otio": shared,
            "timeline.export_edl": shared,
            "timeline.export_aaf": shared,
            "timeline.import_otio": shared,
            "timeline.import_edl": shared,
            "project.set_render_settings": shared,
            "project.add_render_job": shared,
            "project.render_quick_export": shared,
        }
        matrix["write"] = _run_matrix(resolve, WRITE_OPS, write_args)
    matrix["studio_suspects"] = _run_matrix(
        resolve,
        STUDIO_SUSPECTS,
        {
            "project.set_color_science": {"value": "davinciYwg"},
            "project.set_gpu_processing": {"value": "auto"},
        },
    )
    # Flat, not nested under its own name: the Rust side reads this map as
    # `Constants.constants`, so an extra level would fail to deserialise.
    matrix["constants"] = _op_constants({}, resolve)["constants"]
    return {"matrix": matrix}


def _int_or_none(value):
    """Coerce a Resolve frame value, which arrives as float or string.

    `GetStart` and friends report frames, and a fractional result is a real
    half-frame boundary rather than an error, so it is rounded for display but
    never raises.
    """
    if value is None:
        return None
    try:
        return int(round(float(value)))
    except (TypeError, ValueError):
        return None


def _clip_specs(entries):
    if not entries:
        return []
    if isinstance(entries, dict):
        entries = [entries]
    return [entry if isinstance(entry, dict) else {"clip": entry} for entry in entries]


# --------------------------------------------------------------------------
# dispatch
# --------------------------------------------------------------------------


def handle(command, resolve):
    name = command.get("op")
    args = command.get("args") or {}
    handler = OPS.get(name)
    if handler is None:
        return {
            "ok": False,
            "error": "unknown op %r; this bridge serves %d ops (try list_ops)" % (name, len(OPS)),
        }
    try:
        reply = handler(args, resolve)
    except BridgeError as error:
        return {"ok": False, "error": "%s: %s" % (name, error)}
    except KeyError as error:
        # A missing argument is the caller's bug, not Resolve's. Naming the
        # argument beats a raw KeyError.
        return {"ok": False, "error": "%s: missing argument %s" % (name, error)}
    except Exception as error:
        return {
            "ok": False,
            "error": "%s: %s: %s" % (name, type(error).__name__, error),
            "trace": traceback.format_exc()[-400:],
        }
    if not isinstance(reply, dict):
        reply = {"ok": True, "value": reply}
    reply.setdefault("ok", True)
    return reply


# --------------------------------------------------------------------------
# server
# --------------------------------------------------------------------------


def publish(text):
    with open(READY_FILE, "w", encoding="utf-8") as stream:
        stream.write(text)


def main():
    resolve = globals().get("resolve")
    if resolve is None:
        publish("NO_RESOLVE_GLOBAL")
        return 1

    try:
        os.makedirs(STATE_DIR, exist_ok=True)
    except OSError as error:
        publish("NO_STATE_DIR %s" % (error,))
        return 1

    server = socket.socket(socket.AF_INET, socket.SOCK_STREAM)
    server.setsockopt(socket.SOL_SOCKET, socket.SO_REUSEADDR, 1)
    server.bind(("127.0.0.1", 0))
    server.listen(8)
    server.settimeout(ACCEPT_TIMEOUT)
    port = server.getsockname()[1]

    with open(PORT_FILE, "w", encoding="utf-8") as port_file:
        # Named `port_file`, not `stream`: a `with ... as stream` anywhere in
        # this scope silently rebinds the module-level `publish` stream object.
        port_file.write(str(port))
    publish("READY %d" % port)

    deadline = None if LIFETIME_SECONDS <= 0 else time.time() + LIFETIME_SECONDS
    while deadline is None or time.time() < deadline:
        try:
            conn, _addr = server.accept()
        except socket.timeout:
            continue
        except OSError:
            break
        try:
            conn.settimeout(180.0)
            chunks = []
            while True:
                data = conn.recv(65536)
                if not data:
                    break
                chunks.append(data)
                if data.endswith(b"\n") or len(b"".join(chunks)) > 1 << 20:
                    break
            raw = b"".join(chunks).decode("utf-8", "replace").strip()
            if raw:
                try:
                    reply = handle(json.loads(raw), resolve)
                except Exception as error:
                    reply = {
                        "ok": False,
                        "error": "bad request: %s" % (error,),
                        "trace": traceback.format_exc()[-400:],
                    }
            else:
                reply = {"ok": False, "error": "empty request"}
            conn.sendall((json.dumps(reply, default=str) + "\n").encode("utf-8"))
            if isinstance(reply, dict) and reply.get("bye"):
                break
        except OSError:
            pass
        finally:
            try:
                conn.close()
            except OSError:
                pass

    server.close()
    publish("STOPPED")
    return 0


sys.exit(main())
