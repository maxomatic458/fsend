import { STATS_URL } from "../../config";
import type { Route, StatsReport } from "../proto";

/** Reports the bytes received to the server's anonymous stats. */
export function reportReceived(token: string, route: Route, bytes: number): void {
    const report: StatsReport = { token, platform: "web", transport: "webrtc", route, bytes };
    navigator.sendBeacon(STATS_URL, JSON.stringify(report));
}
