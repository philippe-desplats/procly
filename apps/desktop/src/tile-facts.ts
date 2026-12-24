import type { ServiceStatus } from "./protocol/ServiceStatus";
import { formatMinute } from "./time";

/**
 * The last line of a tile: facts the `Response` holds, the one about time on the left and the one that names the item on
 * the right. The protocol carries no end time, and no start time for a Job or a Compose service, so a tile draws none.
 */
export interface TileFacts {
  meta: string;
  fact: string;
}

/** How long something has run, to the largest 2 units that say it. */
export function formatUptime(ms: number): string {
  const seconds = Math.max(0, Math.floor(ms / 1000));
  if (seconds < 60) {
    return `${String(seconds)} s`;
  }
  const minutes = Math.floor(seconds / 60);
  if (minutes < 60) {
    return `${String(minutes)} min`;
  }
  const hours = Math.floor(minutes / 60);
  if (hours < 24) {
    return minutes % 60 === 0 ? `${String(hours)} h` : `${String(hours)} h ${String(minutes % 60)} min`;
  }
  const days = Math.floor(hours / 24);
  return hours % 24 === 0 ? `${String(days)} d` : `${String(days)} d ${String(hours % 24)} h`;
}

/** The Lease of a port, nothing for an item that holds none. */
export function leaseFact(port: number | null): string {
  return port === null ? "" : `Lease ${String(port)}`;
}

/**
 * The facts of a Process service or a Group, read at `at`: how long it has been up and when it started while it is
 * healthy, when it started otherwise, with its Lease while it restarts or once it failed, and that it never started when
 * the Daemon has no row for it. `failed` says whether its end is a failure.
 */
export function serviceFacts(service: ServiceStatus, failed: boolean, at: number): TileFacts {
  if (service.state === "stopped") {
    return { meta: "never started", fact: "" };
  }
  const started = `started ${formatMinute(service.started_at, at)}`;
  if (service.state === "healthy") {
    return { meta: `up ${formatUptime(at - service.started_at)}`, fact: started };
  }
  const leased = service.state === "restarting" || (service.state === "ended" && failed);
  return { meta: started, fact: leased ? leaseFact(service.port) : "" };
}
