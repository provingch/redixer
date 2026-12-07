k6 test script for redixer Phase 5 benchmarks.
Scenarios:
  1. Hot cache: redirects to existing links (cache hits)
  2. Cold cache: redirects to new/expiring links (cache misses -> PostgreSQL)
  3. Link creation: POST /api/links
  4. Rate limiting stress

Usage:
  k6 run --vus 50 --duration 2m benchmarks/k6/redixer-hot-cache.js
  k6 run --vus 50 --duration 2m benchmarks/k6/redixer-cold-cache.js
  etc.

Environment variables needed (set via -e or export):
  REDIXER_DATABASE_URL=postgres://user:pass@host/db
  REDIXER_REDIS_URL=redis://host:6379
  REDIXER_BIND_ADDR=127.0.0.1:8080
  REDIXER_PUBLIC_BASE_URL=http://your-domain.com
  RUST_LOG=info
*/

import http from "k6/http";
import { check, sleep } from "k6";
import { Trend, Rate } from "k6/metrics";

// Custom metrics
export const redirect_latency = new Trend("redixer_redirect_latency_ms");
export const http_req_failed = new Rate("http_req_failed");
export const link_create_latency = new Trend("link_create_latency_ms");

// Base URL - adjust to your deployment
export const BASE_URL = __ENV.REDIXER_BIND_ADDR 
  ? `http://${__ENV.REDIXER_BIND_ADDR}` 
  : "http://127.0.0.1:8080";

// Auth header if needed
export const authParams = {
  headers: {
    "Content-Type": "application/json",
  },
};

// --- Scenario 1: Hot cache (redirects to existing links) ---
export function hotCache() {
  // First, create a link if we don't have one
  // In a real scenario, links would already exist
  const createRes = http.post(
    `${BASE_URL}/api/links`,
    JSON.stringify({ url: "https://example.com/hot-cache" }),
    authParams
  );
  check(createRes, { "created": (r) => r.status === 201 });

  // Now redirect - this should hit the Redis cache
  const code = JSON.parse(createRes.body).code;
  const params = { tags: { route: "/{code}" } };
  const redirectRes = http.get(`${BASE_URL}/${code}`, params);
  
  redirect_latency.add(redirect_res.timings.duration * 1000);
  http_req_failed.add(redirectRes.status >= 400);
  
  sleep(0.1);
}

// --- Scenario 2: Cold cache (redirects that miss cache) ---
export function coldCache() {
  // Create a link with a unique code
  const uniqueSuffix = Math.random().toString(36).substring(2, 8);
  const createRes = http.post(
    `${BASE_URL}/api/links`,
    JSON.stringify({ 
      url: `https://example.com/cold-cache-${uniqueSuffix}`,
      alias: `cold-${uniqueSuffix}`
    }),
    authParams
  );
  check(createRes, { "created": (r) => r.status === 201 });

  const code = JSON.parse(createRes.body).code;
  
  // Multiple redirects should cause cache eventual consistency,
  // but first redirect after creation may miss cache
  const redirectRes = http.get(`${BASE_URL}/${code}`);
  
  redirect_latency.add(redirect_res.timings.duration * 1000);
  http_req_failed.add(redirectRes.status >= 400);
  
  sleep(0.1);
}

// --- Scenario 3: Link creation ---
export function createLink() {
  const payload = JSON.stringify({
    url: `https://example.com/load-test-${__VU}`,
    alias: `__VU__`,  // Will fail if duplicate, k6 handles this
    expires_at: null,
  });

  const res = http.post(
    `${BASE_URL}/api/links`,
    payload,
    authParams
  );
  
  link_create_latency.add(res.timings.duration * 1000);
  check(res, { "created or ok": (r) => r.status === 201 || r.status === 200 });
  
  sleep(0.1);
}

// --- Scenario 4: Rate limiting stress ---
export function rateLimitStress() {
  // Send many requests from the same IP to trigger rate limiting
  const res = http.get(`${BASE_URL}/api/links`, authParams);
  
  http_req_failed.add(res.status >= 400);
  sleep(0.05);
}