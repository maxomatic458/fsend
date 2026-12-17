const KIB = 1024;
const BYTE_UNITS = [
    ["KB", 1],
    ["MB", 1],
    ["GB", 2],
] as const;

export const MS_PER_SEC = 1000;
const SECS_PER_MINUTE = 60;
const MS_PER_MINUTE = SECS_PER_MINUTE * MS_PER_SEC;
const MINUTES_PER_HOUR = 60;
const HOURS_PER_DAY = 24;
const SECS_PER_HOUR = SECS_PER_MINUTE * MINUTES_PER_HOUR;
export const MS_PER_HOUR = SECS_PER_HOUR * MS_PER_SEC;
const MINUTES_PER_DAY = MINUTES_PER_HOUR * HOURS_PER_DAY;

export function formatBytes(bytes: number): string {
    if (bytes < KIB) return `${bytes} B`;

    let value = bytes / KIB;
    let unit = 0;
    // Rounded before picking the unit, so it never shows "1024.0 KB".
    while (unit < BYTE_UNITS.length - 1 && Number(value.toFixed(BYTE_UNITS[unit][1])) >= KIB) {
        value /= KIB;
        unit++;
    }

    const [name, digits] = BYTE_UNITS[unit];

    return `${value.toFixed(digits)} ${name}`;
}

export function formatSpeed(bytesPerSec: number): string {
    return `${formatBytes(bytesPerSec)}/s`;
}

/** "1 file", "2 files". */
export const plural = (n: number, one: string, many: string) => `${n} ${n === 1 ? one : many}`;

/** "2 days, 0 hours, 5 minutes ago". Units above the largest non-zero one are left out. */
export function formatAge(ms: number): string {
    const totalMinutes = Math.floor(ms / MS_PER_MINUTE);
    if (totalMinutes < 1) return "just now";

    const days = Math.floor(totalMinutes / MINUTES_PER_DAY);
    const hours = Math.floor((totalMinutes % MINUTES_PER_DAY) / MINUTES_PER_HOUR);
    const minutes = totalMinutes % MINUTES_PER_HOUR;

    const parts: string[] = [];
    if (days > 0) parts.push(plural(days, "day", "days"));
    if (days > 0 || hours > 0) parts.push(plural(hours, "hour", "hours"));
    parts.push(plural(minutes, "minute", "minutes"));

    return `${parts.join(", ")} ago`;
}

export function formatTime(seconds: number): string {
    if (seconds < 1) return "< 1s";

    // Rounded before splitting, so it never shows "1m 60s".
    const total = Math.round(seconds);
    if (total < SECS_PER_MINUTE) return `${total}s`;
    if (total < SECS_PER_HOUR) {
        return `${Math.floor(total / SECS_PER_MINUTE)}m ${total % SECS_PER_MINUTE}s`;
    }

    const minutes = Math.round(total / SECS_PER_MINUTE);

    return `${Math.floor(minutes / MINUTES_PER_HOUR)}h ${minutes % MINUTES_PER_HOUR}m`;
}

/** The message of a thrown value. */
export const messageOf = (err: unknown): string =>
    err instanceof Error ? err.message : String(err);
