import { vi } from "vitest";

/** Something of which every property is there, does nothing and can be
 *  called: Monaco reads a good part of the DOM while it loads. */
function anything(): object {
  return new Proxy(function () {}, {
    get: (_, key) => {
      if (key === Symbol.toPrimitive) return () => "";
      // Or vitest takes a failed assertion for an element of the page.
      if (key === Symbol.hasInstance) return () => false;
      if (key === "length") return 0;
      return key === "nodeType" ? 1 : anything();
    },
    apply: () => anything(),
    construct: () => anything(),
    set: () => true,
    has: () => true,
  });
}

/** Lets Monaco's editor API load in Node, for tests of what the workbench
 *  does with text models. Import Monaco after calling it. */
export function stubBrowser(): void {
  vi.stubGlobal("window", globalThis);
  vi.stubGlobal("addEventListener", () => {});
  vi.stubGlobal("removeEventListener", () => {});
  vi.stubGlobal("location", new URL("http://127.0.0.1/"));
  vi.stubGlobal("HTMLElement", class {});
  for (const name of [
    "document",
    "matchMedia",
    "UIEvent",
    "MouseEvent",
    "KeyboardEvent",
    "Event",
    "Element",
    "Node",
    "getComputedStyle",
    "requestAnimationFrame",
    "cancelAnimationFrame",
    "MutationObserver",
    "ResizeObserver",
    "customElements",
  ])
    vi.stubGlobal(name, anything());
}
