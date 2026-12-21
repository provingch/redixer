// Redirects whose target is already in Redis. Needs the links seeded by
// benchmarks/run.sh; `setup` requests each one once to fill the cache.

import http from "k6/http";
import { BASE_URL, buildOptions, summary } from "./lib.js";

const LINKS = 1000;

export const options = buildOptions(1500);
export const handleSummary = summary("hot-cache");
http.setResponseCallback(http.expectedStatuses(302));

export function setup() {
  for (let index = 1; index <= LINKS; index += 1) {
    const response = http.get(`${BASE_URL}/bench-${index}`);
    if (response.status !== 302) {
      throw new Error(`bench-${index} is not seeded: ${response.status}`);
    }
  }
}

export default function () {
  const index = 1 + Math.floor(Math.random() * LINKS);
  http.get(`${BASE_URL}/bench-${index}`, { tags: { name: "/{code}" } });
}
