// @vitest-environment node
import { describe, expect, it } from "vitest";

import type { ServiceStatus } from "./protocol/ServiceStatus";
import { formatUptime, serviceFacts } from "./tile-facts";

describe("the uptime of a tile", () => {
  it.each([
    [-1000, "0 s"],
    [59_999, "59 s"],
    [60_000, "1 min"],
    [3_599_000, "59 min"],
    [3_600_000, "1 h"],
    [3_900_000, "1 h 5 min"],
    [86_399_000, "23 h 59 min"],
    [86_400_000, "1 d"],
    [90_000_000, "1 d 1 h"],
  ])("says %i ms as %s", (ms, said) => {
    expect(formatUptime(ms)).toBe(said);
  });
});

describe("the facts of a Process service", () => {
  const AT = Date.UTC(2026, 10, 5, 19, 35, 0);
  const base = { service: "web", port: 18731, reattached: false, started_at: AT - 60_000, restartable: true };

  it("name its Lease while it restarts", () => {
    const facts = serviceFacts({ ...base, state: "restarting" } as ServiceStatus, false, AT);

    expect(facts.fact).toBe("Lease 18731");
  });

  it("name no Lease for a Service that holds no port, whatever its state", () => {
    const facts = serviceFacts({ ...base, port: null, state: "restarting" } as ServiceStatus, false, AT);

    expect(facts.fact).toBe("");
  });

  it("say when it started while it is starting, with no uptime yet", () => {
    const facts = serviceFacts({ ...base, state: "starting" } as ServiceStatus, false, AT);

    expect(facts).toMatchObject({ meta: "started 19:34", fact: "" });
  });
});
