k6 benchmark for redixer click event publishing performance.
Measures latency of click event publishes to Redis stream after redirects.
This exercises the "analytic writes stay off the redirect's critical path" design.

Environment vars (export before running):
  REDIXER_DATABASE_URL=postgres://user:pass@host/db
  REDIXER_REDIS_URL=redis://host:6379
  REDIXER_BIND_ADDR=127.0.0.1:8080
  REDIXER_CLICK_STREAM_KEY=redixer:clicks
  RUST_LOG=info

k6 run --vus 50 --duration 2m benchmarks/k6/redixer-click-publish.js
*/

import http from "k6/http";
import { check, sleep } from "k6";
import { Trend, Rate } from "k6/metrics";

// Metrics
export const click_publish_latency = new Trend("redixer_click_publish_latency_ms");
export const http_req_failed = new Rate("http_req_failed");

// Base URL
export const BASE_URL = __ENV.REDIXER_BIND_ADDR 
  ? `http://${__ENV.REDIXER_BIND_ADDR}` 
  : "http://127.0.0.1:8080";

// Create a link first, then redirect multiple times to publish clicks
export function setup() {
  const payload = JSON.stringify({
    url: "https://example.com/click-benchmark",
    alias: "clickbench",
  });
  
  const createRes = http.post(`${BASE_URL}/api/links`, payload, {
    headers: { "Content-Type": "application/json" },
  });
  
  check(createRes, { "created": (r) => r.status === 201 });
  const body = JSON.parse(createRes.body);
  return { code: body.code };
}

export default function(data) {
  const code = data.code;
  
  // Each redirect publishes a click event to Redis stream
  const start = Date.now();
  const redirectRes = http.get(`${BASE_URL}/${code}`);
  const durationMs = Date.now() - start;
  
  click_publish_latency.add(durationMs);
  http_req_failed.add(redirectRes.status >= 400);
  
  check(redirectRes, {
    "302 redirect": (r) => r.status === 302,
  });
  
  sleep(0.02);
}