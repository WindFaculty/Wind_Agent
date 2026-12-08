/**
 * Dựng video lịch sử phát triển repo bằng Gource + ffmpeg.
 *
 *   bun scripts/history-video.ts [--dry-run] [--since YYYY-MM-DD] [--out <file.mp4>]
 *                                [--gource <exe>] [--ffmpeg <exe>] [--size 1920x1080]
 *
 * Chú thích trên video lấy từ các mốc có trường `date` trong view timeline của
 * docs/model/windagent.model.json. Video ghi vào .winddoc/history/ (Git bỏ qua).
 */
import { spawn, spawnSync } from 'node:child_process';
import fs from 'node:fs';
import path from 'node:path';

interface Args {
  dryRun: boolean;
  since?: string;
  out: string;
  gource: string;
  ffmpeg: string;
  size: string;
}

const root = path.resolve(import.meta.dir, '..');

/** winget (acaudwell.Gource) cài vào %LOCALAPPDATA%Gource mà không thêm PATH. */
function defaultGource(): string {
  const local = process.env.LOCALAPPDATA ? path.join(process.env.LOCALAPPDATA, 'Gource', 'gource.exe') : '';
  return local && fs.existsSync(local) ? local : 'gource';
}

function parseArgs(argv: string[]): Args {
  const args: Args = {
    dryRun: false,
    out: path.join(root, '.winddoc', 'history', 'windagent-history.mp4'),
    gource: defaultGource(),
    ffmpeg: 'ffmpeg',
    size: '1920x1080',
  };
  for (let i = 0; i < argv.length; i++) {
    const a = argv[i];
    const next = () => {
      const v = argv[++i];
      if (!v) throw new Error(`Thiếu giá trị cho ${a}`);
      return v;
    };
    if (a === '--dry-run') args.dryRun = true;
    else if (a === '--since') args.since = next();
    else if (a === '--out') args.out = path.resolve(next());
    else if (a === '--gource') args.gource = next();
    else if (a === '--ffmpeg') args.ffmpeg = next();
    else if (a === '--size') args.size = next();
    else throw new Error(`Tham số lạ: ${a}`);
  }
  if (args.since && !/^\d{4}-\d{2}-\d{2}$/.test(args.since)) throw new Error('--since cần dạng YYYY-MM-DD');
  if (!/^\d+x\d+$/.test(args.size)) throw new Error('--size cần dạng 1920x1080');
  return args;
}

function available(exe: string, flag: string): boolean {
  const r = spawnSync(exe, [flag], { stdio: 'ignore', shell: false });
  return r.error === undefined;
}

/** Dòng caption Gource: `<unix-timestamp>|<text>`, sắp theo thời gian. */
function buildCaptions(): string[] {
  const modelPath = path.join(root, 'docs', 'model', 'windagent.model.json');
  if (!fs.existsSync(modelPath)) return [];
  const model = JSON.parse(fs.readFileSync(modelPath, 'utf8')) as {
    views: { type: string; tracks?: { items: { title: string; date?: string }[] }[] }[];
  };
  const lines: [number, string][] = [];
  for (const view of model.views) {
    if (view.type !== 'timeline') continue;
    for (const track of view.tracks ?? []) {
      for (const item of track.items) {
        if (!item.date) continue;
        lines.push([Math.floor(Date.parse(`${item.date}T12:00:00+07:00`) / 1000), item.title.replace(/\|/g, '/')]);
      }
    }
  }
  return lines.sort((a, b) => a[0] - b[0]).map(([ts, text]) => `${ts}|${text}`);
}

async function main(): Promise<number> {
  const args = parseArgs(process.argv.slice(2));
  const workDir = path.dirname(args.out);
  const captionFile = path.join(workDir, 'captions.txt');
  const captions = buildCaptions();

  const gourceArgs = [
    root,
    `-${args.size}`,
    '--title', 'WindAgent',
    '--seconds-per-day', '0.25',
    '--auto-skip-seconds', '0.5',
    '--file-idle-time', '0',
    '--max-files', '0',
    '--hide', 'mouse,progress',
    '--key',
    '--date-format', '%d/%m/%Y',
    '--output-framerate', '60',
    '--output-ppm-stream', '-',
    ...(captions.length ? ['--caption-file', captionFile, '--caption-duration', '4', '--caption-size', '28'] : []),
    ...(args.since ? ['--start-date', args.since] : []),
  ];
  const ffmpegArgs = [
    '-y', '-r', '60', '-f', 'image2pipe', '-vcodec', 'ppm', '-i', '-',
    '-vcodec', 'libx264', '-preset', 'medium', '-pix_fmt', 'yuv420p', '-crf', '23',
    args.out,
  ];

  if (args.dryRun) {
    console.log(`Chú thích (${captions.length}) → ${captionFile}`);
    for (const c of captions) console.log(`  ${c}`);
    console.log(`\n${args.gource} ${gourceArgs.join(' ')} \\\n  | ${args.ffmpeg} ${ffmpegArgs.join(' ')}`);
    return 0;
  }

  const missing = [
    available(args.gource, '--help') ? null : `Gource (${args.gource})`,
    available(args.ffmpeg, '-version') ? null : `ffmpeg (${args.ffmpeg})`,
  ].filter(Boolean);
  if (missing.length) {
    console.error(`Không tìm thấy ${missing.join(' và ')} trên PATH. Xem docs/atlas/tools.html#video-lich-su.`);
    return 2;
  }

  fs.mkdirSync(workDir, { recursive: true });
  fs.writeFileSync(captionFile, captions.join('\n') + (captions.length ? '\n' : ''), 'utf8');

  const gource = spawn(args.gource, gourceArgs, { stdio: ['ignore', 'pipe', 'inherit'] });
  const ffmpeg = spawn(args.ffmpeg, ffmpegArgs, { stdio: ['pipe', 'inherit', 'inherit'] });
  gource.stdout.pipe(ffmpeg.stdin);
  const code = await new Promise<number>((resolve) => ffmpeg.on('close', (c) => resolve(c ?? 1)));
  if (code === 0) console.log(`Video: ${args.out}`);
  return code;
}

main().then(
  (code) => process.exit(code),
  (err: unknown) => {
    console.error(err instanceof Error ? err.message : String(err));
    process.exit(1);
  },
);
