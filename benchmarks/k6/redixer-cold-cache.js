k6 benchmark for redixer cold cache redirect performance.
Measures latency when the redirect target is NOT in Redis cache (cache miss),
forcing a fall back to PostgreSQL, then cache fill on the next request.
Scenario: First redirect after link creation (cache miss), then subsequent redirects.

Environment vars (export before running):
  REDIXER_DATABASE_URL=postgres://user:pass@host/db
  REDIXER_REDIS_URL=redis://host:6379
  REDIXER_BIND_ADDR=127.0.0.1:8080
  RUST_LOG=info

k6 run --vus 50 --duration 2m benchmarks/k6/redixer-cold-cache.js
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

// Setup: create a unique link per VU
export function setup() {
  const uniqueSuffix = Math.random().toString(36).substring(2, 12);
  const payload = JSON.stringify({
    url: `https://example.com/cold-cache-target-${uniqueSuffix}`,
    alias: `cold-${uniqueSuffix}`,
  });
  
  const createRes = http.post(`${BASE_URL}/api/links`, payload, {
    headers: { "Content-Type": "application/json" },
  });
  
  check(createRes, { "created": (r) => r.status === 201 });
  
  const body = JSON.parse(createRes.body);
  return { code: body.code, suffix: uniqueSuffix };
}

export default function(data) {
  const code = data.code;
  const params = { tags: { route: "/{code}" } };
  
  // First redirect: should be a cache miss (cold)
  const start = Date.now();
  const redirectRes = http.get(`${BASE_URL}/${code}`, params);
  const durationMs = Date.now() - start;
  
  redirect_latency.add(durationMs);
  http_req_failed.add(redirectRes.status >= 400);
  
  check(redirectRes, {
    "redirects or 404/410": (r) => [302, 404, 410].includes(r.status),
  });
  
  // Second redirect: cache should now be warm
  const start2 = Date.now();
  const redirectRes2 = http.get(`${BASE_URL}/${code}`, params);
  const durationMs2 = Date.now() - start2;
  
  redirect_latency.add(durationMs2);
  http_req_failed.add(redirectRes2.status >= 400);
  
  check(redirectRes2, {
    "is 302 (warm cache)": (r) => r.status === 302,
  });
  
  sleep(0.05);
}