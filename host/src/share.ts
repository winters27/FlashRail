/**
 * A worker's share of a core, in percent to one decimal place, from its event
 * loop utilization over a window.
 *
 * Held to 0..100. The utilization is read on the host's thread from counters
 * the worker's thread keeps, and two readings a moment apart can disagree by a
 * hair the wrong way: a nearly idle worker read -0.3% once, on a loaded
 * machine, and a share of a core below zero is not a reading.
 *
 * One decimal place. The difference between 0.4% and 0.7% of a core is not a
 * difference anybody acts on, and the digits after it are noise.
 */
export function coreShare(utilization: number): number {
  return Math.round(Math.min(Math.max(utilization, 0), 1) * 1000) / 10;
}
