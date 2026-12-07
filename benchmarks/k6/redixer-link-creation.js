k6 benchmark for redixer link creation performance.
Measures latency of POST /api/links under concurrent load.
Scenario: Create links with concurrent VUs, measuring creation time.

Environment vars (export before running):
  REDIXER_DATABASE_URL=postgres://user:pass@host/db
  REDIXER_REDIS_URL=redis://host:6379
  REDIXER_BIND_ADDR=127.0.0.1:8080
  RUST_LOG=info

k6 run --vus 50 --duration 2m benchmarks/k6/redixer-link-creation.js
*/

import http from "k6/http";
import { check, sleep } from "k6";
import { Trend, Rate } from "k6/metrics";

// Metrics
export const link_create_latency = new Trend("link_create_latency_ms");
export const http_req_failed = new Rate("http_req_failed");

// Base URL
export const BASE_URL = __ENV.REDIXER_BIND_ADDR 
  ? `http://${__ENV.REDIXER_BIND_ADDR}` 
  : "http://127.0.0.1:8080";

// Config: number of unique links to create per VU
export const NUM_LINKS = 10;

// Payload template - alias will be appended with VU number
const BASE_PAYLOAD = JSON.stringify({
  url: "https://example.com/load-test-target",
  expires_at: null,
});

export default function() {
  // Create a unique alias per iteration to avoid conflicts
  const payload = JSON.stringify({
    url: `https://example.com/load-test-${__VU}-${__ITER}`,
    alias: `__iter_${__ITER}`,  // Will conflict; the code retries automatically
    expires_at: null,
  });

  const res = http.post(
    `${BASE_URL}/api/links`,
    payload,
    { headers: { "Content-Type": "application/json" } }
  );
  
  link_create_latency.add(res.timings.duration * 1000);
  http_req_failed.add(res.status >= 400);
  
  check(res, {
    "created 201": (r) => r.status === 201,
    "ok 200": (r) => r.status === 200,
  });
  
  sleep(0.05);
}