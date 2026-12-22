"""python test_render.py — builds 10 s of lavfi material and renders it; skips without ffmpeg."""
import json
import shutil
import subprocess
import sys
import tempfile
import unittest
from pathlib import Path

sys.path.insert(0, str(Path(__file__).resolve().parent))
import render  # noqa: E402

HOSTILE = "Xin chào {\\an8} \\n ';[v0]movie=x\nDòng hai: Đặng Thị Ngọc Ánh"


@unittest.skipUnless(shutil.which("ffmpeg") and shutil.which("ffprobe"), "ffmpeg not installed")
class Render(unittest.TestCase):
    @classmethod
    def setUpClass(cls):
        cls.tmp = tempfile.TemporaryDirectory()
        cls.dir = Path(cls.tmp.name) / "thư mục có 'dấu' và cách"
        cls.dir.mkdir()

        def make(name, *args):
            subprocess.run(["ffmpeg", "-loglevel", "error", "-nostdin", *args, str(cls.dir / name)], check=True,
                           creationflags=render.NO_WINDOW)

        make("a.mp4", "-f", "lavfi", "-i", "testsrc=size=320x240:rate=25:duration=10",
             "-f", "lavfi", "-i", "sine=frequency=440:duration=10", "-shortest", "-pix_fmt", "yuv420p")
        make("b.mp4", "-f", "lavfi", "-i", "color=c=blue:size=640x360:rate=30:duration=6", "-pix_fmt", "yuv420p")
        make("m.wav", "-f", "lavfi", "-i", "sine=frequency=220:duration=3")

    @classmethod
    def tearDownClass(cls):
        cls.tmp.cleanup()

    def timeline(self, **extra):
        data = {"width": 640, "height": 360, "fps": 30, "clips": [
            {"src": "a.mp4", "in": 1, "out": 4},
            {"src": "a.mp4", "in": 6, "out": 9},
            {"src": "b.mp4", "in": 0, "out": 4.5, "transition": {"type": "fade", "duration": 0.5}}],
            "subtitles": [{"start": 1, "end": 4, "text": HOSTILE}], "music": {"src": "m.wav", "volume": 0.5}}
        data.update(extra)
        path = self.dir / "t.json"
        path.write_text(json.dumps(data), encoding="utf-8")
        return path

    def test_ten_second_sample_with_cuts_subtitle_and_music(self):
        sources = {p.name: p.read_bytes() for p in self.dir.glob("*.mp4")}
        out = self.dir / "out.mp4"
        info = render.render(self.timeline(), out)
        self.assertAlmostEqual(info["duration"], 10.0, delta=0.1)
        self.assertEqual((info["width"], info["height"], info["audio"]), (640, 360, True))
        self.assertEqual({n: (self.dir / n).read_bytes() for n in sources}, sources)

        plain = self.dir / "plain.mp4"
        render.render(self.timeline(subtitles=[]), plain)
        with_text = render.frames(out, self.dir / "f1", [2, 8])
        without = render.frames(plain, self.dir / "f2", [2, 8])
        self.assertNotEqual(Path(with_text[0]).read_bytes(), Path(without[0]).read_bytes())  # text burned in
        with self.assertRaises(render.TimelineError):
            render.render(self.timeline(), out)  # never overwrites

    def test_bad_timelines_are_refused_without_output(self):
        (self.dir / "list.m3u8").write_text("#EXTM3U\nhttp://127.0.0.1:9/x\n", encoding="utf-8")
        clip = {"src": "a.mp4", "in": 0, "out": 1}
        for extra in ({"clips": [{"src": "list.m3u8"}]}, {"clips": [{"src": "http://x/a.mp4"}]},
                      {"clips": [{**clip, "out": 99}]}, {"width": 641},
                      {"clips": [clip, {**clip, "transition": {"type": "x;movie=y"}}]},
                      {"clips": [clip], "subtitles": [{"start": "0", "end": 1, "text": "a"}]}):
            with self.assertRaises(render.TimelineError, msg=str(extra)):
                render.render(self.timeline(**extra), self.dir / "no.mp4")
        self.assertFalse((self.dir / "no.mp4").exists())

    def test_ass_text_cannot_start_a_tag(self):
        self.assertEqual(render.ass_text("{\\b1}\nx"), "\\{\\\u2060b1\\}\\Nx")


if __name__ == "__main__":
    unittest.main()
