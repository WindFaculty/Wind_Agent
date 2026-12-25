const clock = new Intl.DateTimeFormat("vi-VN", { hour: "2-digit", minute: "2-digit", hour12: false });
const day = new Intl.DateTimeFormat("vi-VN", { day: "2-digit", month: "2-digit" });
const usd = new Intl.NumberFormat("vi-VN", { minimumFractionDigits: 2, maximumFractionDigits: 2 });

export const formatTime = (ms: number): string => clock.format(ms);

/** Time for today, date for older days. */
export function formatWhen(ms: number, now = Date.now()): string {
  return new Date(ms).toDateString() === new Date(now).toDateString() ? clock.format(ms) : day.format(ms);
}

/** Takes the decimal string that the API sends. */
export const formatUsd = (amount: string): string => {
  const value = Number(amount);
  return value > 0 && value < 0.01 ? "dưới 0,01 USD" : `${usd.format(value)} USD`;
};

export const baseName = (path: string): string => path.split(/[\\/]/).at(-1) ?? path;

const short = new Intl.NumberFormat("vi-VN", { maximumFractionDigits: 2 });

/** Takes the decimal string that the API sends, without a unit. */
export const formatDecimal = (amount: string): string => short.format(Number(amount));

/** 940, 12,5 nghìn, 3,11 triệu. */
export const formatCount = (count: number): string =>
  count >= 1e6 ? `${short.format(count / 1e6)} triệu` : count >= 1e4 ? `${short.format(Math.round(count / 100) / 10)} nghìn` : short.format(count);

export const formatPercent = (ratio: number): string => `${Math.round(ratio * 100)}%`;

export const formatGib = (mib: number): string => `${new Intl.NumberFormat("vi-VN", { maximumFractionDigits: 1 }).format(mib / 1024)} GB`;

/** "dưới 1 phút", "19 phút", "2 giờ 5 phút". */
export function formatSpan(ms: number): string {
  const minutes = Math.floor(ms / 60_000);
  if (minutes < 1) return "dưới 1 phút";
  if (minutes < 60) return `${minutes} phút`;
  const rest = minutes % 60;
  return `${Math.floor(minutes / 60)} giờ${rest > 0 ? ` ${rest} phút` : ""}`;
}

const clockSeconds = new Intl.DateTimeFormat("vi-VN", { hour: "2-digit", minute: "2-digit", second: "2-digit", hour12: false });
export const formatTimeSeconds = (ms: number): string => clockSeconds.format(ms);

export const formatGb = (bytes: number): string => formatGib(bytes / 1024 ** 2);

/** Speed of a network, from bytes per second. */
export const formatRate = (bytes: number): string =>
  bytes >= 1024 ** 2 ? `${short.format(bytes / 1024 ** 2)} MB/giây` : `${Math.round(bytes / 1024)} KB/giây`;
