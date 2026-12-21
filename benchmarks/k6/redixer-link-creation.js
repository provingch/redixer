// Authenticated POST /api/links with generated codes, all from one account.
// The rate limiter runs with a raised limit; see docker-compose.bench.yml.

import http from "k6/http";
import { BASE_URL, buildOptions, summary } from "./lib.js";

const JSON_HEADERS = { "Content-Type": "application/json" };

export const options = buildOptions(500);
export const handleSummary = summary("link-creation");
http.setResponseCallback(http.expectedStatuses(201));

export function setup() {
  // The stack is disposable and unreachable from outside its own network.
  const response = http.post(
    `${BASE_URL}/api/auth/register`,
    JSON.stringify({ username: "bench", password: "bench-only-password" }),
    { headers: JSON_HEADERS },
  );
  if (response.status !== 201) {
    throw new Error(`registration failed: ${response.status}`);
  }
  return { cookie: `rdx_sess=${response.cookies.rdx_sess[0].value}` };
}

export default function ({ cookie }) {
  http.post(
    `${BASE_URL}/api/links`,
    JSON.stringify({ url: `https://example.com/bench/${__VU}/${__ITER}` }),
    { headers: { ...JSON_HEADERS, Cookie: cookie } },
  );
}
