// Redirects that miss Redis: every request uses a link that was never visited,
// so it reads PostgreSQL and fills the cache. Needs the links seeded by
// benchmarks/run.sh. "Cold" refers to Redis; PostgreSQL has the rows in memory.

import http from "k6/http";
import exec from "k6/execution";
import { BASE_URL, buildOptions, summary } from "./lib.js";

// Each phase reads its own range, so no link is requested twice. The ranges add
// up to the 800,000 links seeded by run.sh.
const RANGES = {
  warmup: { first: 1, size: 150000 },
  steady: { first: 150001, size: 50000 },
  max: { first: 200001, size: 600000 },
};

export const options = buildOptions(1500);
export const handleSummary = summary("cold-cache");
http.setResponseCallback(http.expectedStatuses(302));

export default function () {
  const { name, iterationInTest } = exec.scenario;
  const range = RANGES[name];
  if (iterationInTest >= range.size) {
    exec.test.abort("ran out of unvisited links; seed more");
  }
  http.get(`${BASE_URL}/bench-${range.first + iterationInTest}`, {
    tags: { name: "/{code}" },
  });
}
