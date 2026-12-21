// The hot cache scenario on links with a scan limit that is never reached.
// Compare it with redixer-hot-cache.js to see what the limit costs.

import { summary } from "./lib.js";

export { default, options, setup } from "./redixer-hot-cache.js";
export const handleSummary = summary("hot-cache-limited");
