k6 test for redixer hot cache redirect performance.
Measures latency of GET /:code when the redirect target is already cached in Redis.
Scenario: 50 VUs, 2 minutes, redirect to existing cached links.

Environment vars (export before running):
  REDIXER_DATABASE_URL=postgres://user:pass@host/db
  REDIXER_REDIS_URL=redis://host:6379
  REDIXER_BIND_ADDR=127.0.0.1:8080
  RUST_LOG=info

k6 run --vus 50 --duration 2m benchmarks/k6/redixer-hot-cache.js
*/

import http from "k6/http";
import { check, sleep } from "k6";
import { Trend, Rate } from "k6/metrics";

// Metrics
export const redirect_latency = new Trend("redixer_redirect_latency_ms");
export const http_req_failed = new Rate("http_req_failed");

// Base URL
export const BASE_URL = __ENV.REDIXER_BIND_ADDR 
  ? `http://${__ENV.REDIXER_BIND_ADDR}` 
  : "http://127.0.0.1:8080";

// Pre-create a link in setup (or run separately)
const CREATE_PAYLOAD = JSON.stringify({
  url: "https://example.com/hot-cache-target",
  alias: "hotcache",
});

export function setup() {
  // Create a link if it doesn't exist
  const createRes = http.post(`${BASE_URL}/api/links`, CREATE_PAYLOAD, {
    headers: { "Content-Type": "application/json" },
  });
  if (createRes.status !== 201) {
    console.log(`Link may already exist: status=${createRes.status}`);
  }
  // Extract the code for redirect
  const body = JSON.parse(createRes.body);
  return { code: body.code };
}

export default function(data) {
  const code = data.code;
  const params = { tags: { route: "/{code}" } };
  
  const start = Date.now();
  const redirectRes = http.get(`${BASE_URL}/${code}`, params);
  const durationMs = Date.now() - start;
  
  redirect_latency.add(durationMs);
  http_req_failed.add(redirectRes.status >= 400);
  
  check(redirectRes, {
    "is 302": (r) => r.status === 302,
    "has location header": (r) => r.headers["Location"] !== undefined,
  });
  
  sleep(0.05);
}