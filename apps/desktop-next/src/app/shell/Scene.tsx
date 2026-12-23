import css from "./Shell.module.css";

const LINES = Array.from({ length: 16 }, (_, k) => {
  const y = 90 + k * 52;
  const a = 30 + ((k * 37) % 50);
  return {
    d: `M-40 ${y}C${260 + k * 14} ${y - a * 2} ${560 - k * 9} ${y + a * 2.2} 900 ${y - a * 0.4}S1300 ${y - a * 1.6} 1700 ${y + a * 0.5}`,
    width: 1 + (k % 4) * 1.4,
    opacity: 0.1 + (k % 5) * 0.055,
  };
});

/** Streamlines behind the floating panels. */
export const Scene = () => (
  <svg className={css.scene} viewBox="0 0 1600 900" preserveAspectRatio="xMidYMid slice" aria-hidden="true">
    <defs>
      <linearGradient id="sky" x1="0" y1="0" x2=".7" y2="1">
        <stop offset="0" stopColor="var(--sky-1)" />
        <stop offset=".55" stopColor="var(--sky-2)" />
        <stop offset="1" stopColor="var(--sky-3)" />
      </linearGradient>
    </defs>
    <rect width="1600" height="900" fill="url(#sky)" />
    {LINES.map((line) => (
      <path key={line.d} d={line.d} strokeWidth={line.width} opacity={line.opacity} />
    ))}
  </svg>
);
