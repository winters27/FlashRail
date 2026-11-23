/**
 * Svelte's `mount` and `unmount` for component tests, with each component
 * tied to the case that mounted it.
 *
 * A case that times out is not stopped: vitest fails it, runs the hooks and
 * starts the next case while the timed-out one carries on in the background.
 * Whatever it mounts after that, or had mounted where `afterEach` could not
 * see it, stays mounted and listening on the window, so every later case's
 * keys are heard twice. So a component mounted here is unmounted the moment
 * its case ends, timed out or not, and one mounted by a case that has already
 * timed out is unmounted at once and stops that case where it stands.
 *
 * "Its case" is the case whose code called `mount`, not whichever case is
 * running at that moment: each case runs inside its own async context, which
 * follows that case's code through every await, even after vitest has moved
 * on to the next.
 *
 * `unmount` is safe to call again on a component already unmounted, so a
 * file's own `afterEach` and a case that unmounts on purpose need no change.
 */
import { AsyncLocalStorage } from "node:async_hooks";
import * as svelte from "svelte";
import { aroundEach, type TestContext } from "vitest";

const running = new AsyncLocalStorage<TestContext>();

aroundEach(async (runTest, context) => {
  await running.run(context, runTest);
});

/** Components mounted here and not yet unmounted. */
const live = new WeakSet<object>();

export function unmount(
  component: Record<string, unknown>,
  options?: { outro?: boolean },
): Promise<void> {
  if (!live.has(component)) return Promise.resolve();
  live.delete(component);
  return svelte.unmount(component, options);
}

export const mount: typeof svelte.mount = (component, options) => {
  const view = svelte.mount(component, options);
  live.add(view);

  const context = running.getStore();
  if (!context) return view;

  const end = () => void unmount(view, { outro: false });

  if (context.signal.aborted) {
    end();
    throw new Error(
      `"${context.task.name}" mounted a component after it had timed out; it was unmounted at once`,
    );
  }

  context.signal.addEventListener("abort", end, { once: true });
  context.onTestFinished(end);
  return view;
};
