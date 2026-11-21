/**
 * The seam between the extension-facing API and the worker that hosts it.
 *
 * Extension code imports "@raycast/api" and calls functions on it. Those
 * functions need to reach the Rust host, but the API module must not know how
 * that happens, so the worker installs a bridge before running the entrypoint.
 *
 * Vicinae does the equivalent by assigning `globalThis.vicinae`. This is the
 * same idea with a narrower surface and real types.
 */

import type { Renderer } from "../render/renderer";
import type { RpcParams } from "../proto/rpc";

export interface Environment {
  extensionName: string;
  commandName: string;
  commandMode: "view" | "no-view";
  assetsPath: string;
  supportPath: string;
  isDevelopment: boolean;
  raycastVersion: string;
  textSize: "medium" | "large";
  launchType: "userInitiated" | "background";
}

/** The worker owns the view stack; useNavigation just drives it. */
export interface Navigation {
  /**
   * Shows a view on top of the current one.
   *
   * `onPop` is Raycast's: the caller is told when its screen is left again,
   * which is where an extension refreshes the list it pushed away from. It
   * belongs to the entry rather than to the stack, so it is remembered here
   * with the view it was given for.
   */
  push(view: unknown, onPop?: () => void): void;
  pop(): void;
}

export interface Bridge {
  /** Calls a host method and waits for its result, e.g. "Clipboard/copy". */
  request<T = unknown>(method: string, params?: RpcParams): Promise<T>;
  /** Fire-and-forget notification to the host. */
  emit(method: string, params?: RpcParams): void;
  renderer: Renderer;
  navigation: Navigation;
  environment: Environment;
  preferences: Record<string, unknown>;
  launchArguments: Record<string, unknown>;
  /**
   * The thing this command was run on, when it was run as an action.
   *
   * Absent for an ordinary launch. `@flashrail/api`'s `actionTarget` is the only
   * reader; it is here rather than on `environment` because `environment` is
   * Raycast's shape and an extension written for Raycast should not find an
   * extra field in it.
   */
  on?: FlashrailObject;
  /**
   * What this extension has been allowed to reach, live.
   *
   * The same array the module gate reads, not a copy of it: somebody revoking
   * a permission in Settings reaches a running command, and an extension
   * asking what it holds has to get the answer the gate would give.
   */
  capabilities: readonly string[];
}

/** One thing in Flashrail. Mirrors Rust's `Object`; see `../flashrail/index.ts`. */
export interface FlashrailObject {
  kind: string;
  id: string;
  target: string;
  title: string;
  mode: string;
}

let current: Bridge | undefined;

export function setBridge(bridge: Bridge): void {
  current = bridge;
}

export function getBridge(): Bridge {
  if (!current) {
    // Reaching here means API code ran outside a worker, which is a wiring
    // bug rather than anything an extension author can cause.
    throw new Error("flashrail: extension API used before the host bridge was installed");
  }
  return current;
}

export function hasBridge(): boolean {
  return current !== undefined;
}
