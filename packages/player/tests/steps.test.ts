import { describe, expect, it } from "vitest";
import { stepsOf } from "../src/steps";
import type { DcastDocument, DcastEvent, DomcastPlayer } from "../src/types";

const ptr = (t: number, k: string, id: number, x = 10, epoch = 0) => [t, "ptr", { epoch, k, x, y: 10, id }] as unknown as DcastEvent;
const press = (t: number, id: number, x = 10, epoch = 0) => [ptr(t, "d", id, x, epoch), ptr(t + 50, "u", id, x, epoch), ptr(t + 60, "c", id, x, epoch)];
const steps = (events: DcastEvent[], annotations: { t: number; text: string }[] = [], markers: { ms: number; name: string; label?: string }[] = []) =>
  stepsOf({ doc: () => ({ events, annotations }) as unknown as DcastDocument, meta: () => ({ markers }) } as unknown as DomcastPlayer);
const at = (events: DcastEvent[]) => steps(events).map((s) => [s.at, s.nodeId]);

describe("stepsOf", () => {
  it("stops before the press, once per click", () => {
    expect(at([...press(1000, 1), ...press(3000, 1)])).toEqual([[999, 1], [2999, 1]]);
    expect(at([ptr(1000, "d", 1), ptr(1500, "m", 1), ptr(4000, "u", 1), ptr(4010, "c", 1)])).toEqual([[999, 1]]); // a slider
    expect(at([ptr(700, "c", 5)])).toEqual([[699, 5]]); // from the keyboard
    expect(at(press(0, 1))).toEqual([[0, 1]]);
  });
  it("takes a double click, and a label's click on its input, as one", () => {
    expect(at([...press(1000, 1), ...press(1200, 1)])).toEqual([[999, 1]]);
    expect(at([...press(1000, 1), ptr(1061, "c", 2)])).toEqual([[999, 1]]);
    expect(at([...press(1000, 1), ...press(1200, 2, 90)])).toEqual([[999, 1], [1199, 2]]);
    expect(at([...press(1000, 1), ...press(1200, 1, 10, 1)])).toEqual([[999, 1], [1199, 1]]); // same id, next page
  });
  it("counts a press whose page went away, not a drag", () => {
    const nav = [1100, "nav", { epoch: 1, url: "", title: "", kind: "load" }] as DcastEvent;
    expect(at([ptr(1000, "d", 1), nav])).toEqual([[999, 1]]);
    expect(at([ptr(1000, "d", 1), ptr(1040, "u", 1), ptr(1080, "m", 1), nav])).toEqual([]);
    expect(at([ptr(1000, "d", 1), ptr(1300, "u", 1), ptr(5000, "c", 2)])).toEqual([[4999, 2]]);
  });
  it("takes the last annotation, else the last marker label, since the previous click", () => {
    const events = [...press(1000, 1), ...press(3000, 2), ...press(5000, 3)];
    const got = steps(events, [{ t: 1062, text: "at the printed time" }, { t: 2000, text: "a" }, { t: 2500, text: "b" }], [
      { ms: 2900, name: "m", label: "not this" }, { ms: 4000, name: "n", label: "label" }, { ms: 4500, name: "nameless" },
    ]);
    expect(got.map((s) => s.text)).toEqual(["at the printed time", "b", "label"]);
  });
});
