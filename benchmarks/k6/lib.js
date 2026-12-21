// Shared pieces of the benchmark scenarios.
//
// Every run has three phases:
//   warmup  discarded; fills connection pools and caches
//   steady  fixed arrival rate, to compare latency between versions
//   max     closed loop without pauses, to find the throughput ceiling

const STEADY_SECONDS = 20;
const MAX_SECONDS = 20;
const VUS = 50;

export const BASE_URL = __ENV.BASE_URL || "http://api:8080";

export function buildOptions(steadyRate) {
  const thresholds = {};
  for (const scenario of ["steady", "max"]) {
    // Always true: a threshold is what makes k6 export per-phase metrics.
    thresholds[`http_req_duration{scenario:${scenario}}`] = ["max>=0"];
    thresholds[`http_reqs{scenario:${scenario}}`] = ["count>=0"];
    thresholds[`http_req_failed{scenario:${scenario}}`] = ["rate>=0"];
    thresholds[`dropped_iterations{scenario:${scenario}}`] = ["count>=0"];
  }
  return {
    // Following the redirect would send load to the destination site.
    maxRedirects: 0,
    summaryTrendStats: ["min", "avg", "med", "p(95)", "p(99)", "max"],
    thresholds,
    scenarios: {
      warmup: { executor: "constant-vus", vus: VUS, duration: "5s", gracefulStop: "1s" },
      steady: {
        executor: "constant-arrival-rate",
        rate: Number(__ENV.STEADY_RATE || steadyRate),
        timeUnit: "1s",
        duration: `${STEADY_SECONDS}s`,
        startTime: "7s",
        preAllocatedVUs: VUS,
        maxVUs: 200,
        gracefulStop: "1s",
      },
      max: {
        executor: "constant-vus",
        vus: VUS,
        duration: `${MAX_SECONDS}s`,
        startTime: `${7 + STEADY_SECONDS + 2}s`,
        gracefulStop: "1s",
      },
    },
  };
}

export function summary(name) {
  return (data) => {
    const phase = (scenario, seconds) => {
      const values = (metric) => data.metrics[`${metric}{scenario:${scenario}}`]?.values ?? {};
      const duration = values("http_req_duration");
      const round = (value) => Math.round(value * 1000) / 1000;
      return {
        requests: values("http_reqs").count,
        rps: round(values("http_reqs").count / seconds),
        p50_ms: round(duration.med),
        p95_ms: round(duration["p(95)"]),
        p99_ms: round(duration["p(99)"]),
        max_ms: round(duration.max),
        error_rate: values("http_req_failed").rate,
        dropped_iterations: values("dropped_iterations").count ?? 0,
      };
    };
    const result = {
      scenario: name,
      steady: phase("steady", STEADY_SECONDS),
      max: phase("max", MAX_SECONDS),
    };
    return { stdout: `${JSON.stringify(result)}\n` };
  };
}
