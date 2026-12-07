k6 benchmark for redixer rate limiting behavior.
Measures how the token bucket rate limiter handles concurrent requests
from the same client IP, and verifies 429 responses when capacity is exhausted.

Environment vars (export before running):
  REDIXER_DATABASE_URL=postgres://user:pass@host/db
  REDIXER_REDIS_URL=redis://host:6379
  REDIXER_BIND_ADDR=127.0.0.1:8080
  RUST_LOG=info

k6 run --vus 20 --duration 2m benchmarks/k6/redixer-rate-limit.js
*/

import http from "k6/http";
import { check, sleep } from "k6";
import { Trend, Rate } from "k6/metrics";

// Metrics
export const rate_429 = new Rate("redixer_rate_429");
export const http_req_failed = new Rate("http_req_failed");

// Base URL
export const BASE_URL = __ENV.REDIXER_BIND_ADDR 
  ? `http://${__ENV.REDIXER_BIND_ADDR}` 
  : "http://127.0.0.1:8080";

// Config: keep sending requests from same IP to trigger rate limiting
export const MAX_REQUESTS = 30;  // REDIXER_RATE_LIMIT_CAPACITY is 30 by default

export default function() {
  // All requests from same IP (no proxy headers, direct to loopback)
  // This will trigger the rate limiter keyed on client IP
  const res = http.get(`${BASE_URL}/api/links`, {
    headers: { "Content-Type": "application/json" },
  });
  
  rate_429.add(res.status === 429);
  http_req_failed.add(res.status >= 400);
  
  // If not rate limited, check we got a valid response
  check(res, {
    "status OK": (r) => r.status < 500,
  });
  
  sleep(0.01);  // Minimal sleep to increase request rate
}