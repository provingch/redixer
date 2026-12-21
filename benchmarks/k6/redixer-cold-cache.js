// Redirects that miss Redis: every request uses a link that was never visited,
// so it reads PostgreSQL and fills the cache. Needs the links seeded by
// benchmarks/run.sh. "Cold" refers to Redis; PostgreSQL has the rows in memory.

import http from "k6/http";
import exec from "k6/execution";
import { BASE_URL, buildOptions, summary } from "./lib.js";

// Each phase reads its own range, so no link is requested twice.
const RANGE = 200000;
const FIRST = { warmup: 1, steady: 1 + RANGE, max: 1 + 2 * RANGE };

export const options = buildOptions(1500);
export const handleSummary = summary("cold-cache");
http.setResponseCallback(http.expectedStatuses(302));

export default function () {
  const { name, iterationInTest } = exec.scenario;
  if (iterationInTest >= RANGE) {
    exec.test.abort("ran out of unvisited links; seed more");
  }
  http.get(`${BASE_URL}/bench-${FIRST[name] + iterationInTest}`, {
    tags: { name: "/{code}" },
  });
}
