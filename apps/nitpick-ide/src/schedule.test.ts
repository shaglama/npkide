import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { LONG_MS, Schedule, type Rules, type Turn } from "./schedule.js";

beforeEach(() => void vi.useFakeTimers());
afterEach(() => void vi.useRealTimers());

/** A timer set by another one is a millisecond late here. */
const pass = (ms: number) => vi.advanceTimersByTimeAsync(ms + 5);

/** A schedule, and a compiler that takes `time.check` and `time.verify`. */
function setup(rules: Partial<Rules> = {}) {
  const log: string[] = [];
  const at = { front: "a.npk" as string | null, clean: true };
  const time = { check: 100, verify: 1_000, solve: 0 };
  const turn = ({ what, signal, compiled }: Turn) =>
    new Promise<void>((done) => {
      log.push(what);
      signal.addEventListener("abort", () => {
        log.push(`${what} stopped`);
        done();
      });
      setTimeout(() => {
        if (signal.aborted) return;
        compiled(at.clean);
        const end = () => {
          if (!signal.aborted) log.push(`${what} done`);
          done();
        };
        if (what === "verify" && time.solve) setTimeout(end, time.solve);
        else end();
      }, time[what]);
    });
  const schedule = new Schedule(() => at.front, turn);
  schedule.adopt({ pause: 300, verify: "manual", ...rules });
  /** What happened since the last question. */
  const news = () => log.splice(0);
  return { schedule, at, time, news };
}

describe("checks", () => {
  it("come when a program is opened and when the typing pauses", async () => {
    const { schedule, news } = setup();
    await pass(0);
    expect(news()).toEqual(["check"]);
    await pass(100);
    expect(news()).toEqual(["check done"]);
    await pass(60_000);
    expect(news()).toEqual([]);
    for (let key = 0; key < 5; key++) {
      schedule.changed();
      expect(schedule.follows).toBe(true);
      await pass(200);
    }
    expect(news()).toEqual([]);
    await pass(100);
    expect(news()).toEqual(["check"]);
    // The text is another one before the compiler is done.
    await pass(50);
    schedule.changed();
    expect(news()).toEqual(["check stopped"]);
    await pass(400);
    expect(news()).toEqual(["check", "check done"]);
    schedule.opened();
    await pass(100);
    expect(news()).toEqual(["check", "check done"]);
  });

  it("wait as long as the last one took", async () => {
    const { schedule, time, at, news } = setup();
    time.check = 2_000;
    await pass(2_000);
    expect(news()).toEqual(["check", "check done"]);
    schedule.changed();
    await pass(1_950);
    expect(news()).toEqual([]);
    await pass(100);
    expect(news()).toEqual(["check"]);
    // How long it would have taken is not known, but longer than this.
    await pass(1_500);
    time.check = 100;
    schedule.changed();
    await pass(1_950);
    expect(news()).toEqual(["check stopped"]);
    await pass(200);
    expect(news()).toEqual(["check", "check done"]);
    schedule.changed();
    await pass(300);
    expect(news()).toEqual(["check"]);
    await pass(100);
    // Another program has a time of its own.
    time.check = 3_000;
    at.front = "b.npk";
    schedule.opened();
    await pass(3_000);
    at.front = "a.npk";
    schedule.opened();
    await pass(0);
    news();
    schedule.changed();
    await pass(300);
    expect(news()).toEqual(["check stopped", "check"]);
  });

  it("wait for a save when the program takes long", async () => {
    const { schedule, time, news } = setup();
    time.check = LONG_MS + 1;
    await pass(LONG_MS + 1);
    expect(news()).toEqual(["check", "check done"]);
    schedule.changed();
    expect(schedule.follows).toBe(false);
    await pass(60_000);
    expect(news()).toEqual([]);
    time.check = 100;
    schedule.wasSaved();
    await pass(100);
    expect(news()).toEqual(["check", "check done"]);
    // It was the machine that was busy.
    schedule.changed();
    expect(schedule.follows).toBe(true);
    await pass(400);
    expect(news()).toEqual(["check", "check done"]);
  });

  it("do not come without a pause, a compiler or a program", async () => {
    for (const change of [
      (s: Schedule) => s.adopt(null),
      (s: Schedule) => s.adopt({ pause: 0, verify: "manual" }),
      (_: Schedule, at: { front: string | null }) => (at.front = null),
    ]) {
      const { schedule, at, news } = setup();
      change(schedule, at);
      schedule.opened();
      schedule.changed();
      expect(schedule.follows).toBe(false);
      schedule.wasSaved();
      await pass(60_000);
      expect(news()).toEqual([]);
    }
  });

  it("begin when the settings are there, and again after a lost connection", async () => {
    const { schedule, at, news } = setup();
    schedule.adopt(null);
    schedule.opened();
    await pass(10);
    expect(news()).toEqual([]);
    schedule.adopt({ pause: 300, verify: "manual" });
    at.clean = false;
    await pass(100);
    expect(news()).toEqual(["check", "check done"]);
    schedule.adopt({ pause: 300, verify: "manual" });
    await pass(1_000);
    expect(news()).toEqual([]);
    at.clean = true;
    schedule.retry("check");
    await pass(100);
    expect(news()).toEqual(["check", "check done"]);
  });
});

describe("proofs", () => {
  it("follow a save, once the program is known to compile", async () => {
    const { schedule, at, news } = setup({ verify: "on_save" });
    await pass(100);
    expect(news()).toEqual(["check", "check done"]);
    schedule.wasSaved();
    await pass(1_000);
    expect(news()).toEqual(["verify", "verify done"]);
    // The same text again.
    schedule.wasSaved();
    await pass(1_000);
    expect(news()).toEqual([]);
    schedule.changed();
    await pass(1_000);
    expect(news()).toEqual(["check", "check done"]);
    // Saved while it is still being checked, or before.
    schedule.changed();
    await pass(350);
    schedule.wasSaved();
    await pass(1_050);
    expect(news()).toEqual(["check", "check done", "verify", "verify done"]);
    schedule.changed();
    schedule.wasSaved();
    await pass(0);
    expect(news()).toEqual(["check"]);
    await pass(500);
    expect(news()).toEqual(["check done", "verify"]);
    schedule.changed();
    expect(news()).toEqual(["verify stopped"]);
    // A program that the compiler refuses has none.
    at.clean = false;
    schedule.wasSaved();
    await pass(5_000);
    expect(news()).toEqual(["check", "check done"]);
  });

  it("follow a save where nothing is checked while typing", async () => {
    const { schedule, news } = setup({ pause: 0, verify: "on_save" });
    schedule.opened();
    schedule.changed();
    await pass(5_000);
    expect(news()).toEqual([]);
    schedule.wasSaved();
    await pass(1_000);
    expect(news()).toEqual(["verify", "verify done"]);
  });

  it("are tried again when the connection is back", async () => {
    const { schedule, news } = setup({ verify: "on_save" });
    schedule.wasSaved();
    await pass(1_500);
    expect(news()).toEqual(["check", "check done", "verify", "verify done"]);
    schedule.retry("verify");
    await pass(1_500);
    expect(news()).toEqual(["verify", "verify done"]);
    schedule.retry("check");
    await pass(1_500);
    expect(news()).toEqual(["check", "check done", "verify", "verify done"]);
  });

  it("follow every check, or only the button", async () => {
    const always = setup({ verify: "on_type" });
    await pass(1_100);
    expect(always.news()).toEqual(["check", "check done", "verify", "verify done"]);
    always.schedule.changed();
    await pass(400);
    expect(always.news()).toEqual(["check", "check done", "verify"]);
    always.schedule.close();
    const never = setup();
    never.schedule.wasSaved();
    await pass(5_000);
    expect(never.news()).toEqual(["check", "check done"]);
  });

  it("are not begun again when the person stopped them", async () => {
    const { schedule, time, news } = setup({ verify: "on_save" });
    time.solve = 5_000;
    schedule.wasSaved();
    await pass(1_500);
    expect(news()).toEqual(["check", "check done", "verify"]);
    schedule.cancel();
    schedule.wasSaved();
    await pass(10_000);
    expect(news()).toEqual(["verify stopped"]);
    // Not by the other button either, but by their own.
    schedule.ask("check");
    await pass(10_000);
    expect(news()).toEqual(["check", "check done"]);
    schedule.ask("verify");
    await pass(10_000);
    expect(news()).toEqual(["verify", "verify done"]);
    schedule.ask("check");
    await pass(10_000);
    expect(news()).toEqual(["check", "check done", "verify", "verify done"]);
    schedule.cancel();
    schedule.changed();
    schedule.wasSaved();
    await pass(10_000);
    expect(news()).toEqual(["check", "check done", "verify", "verify done"]);
  });
});

describe("a person who asks", () => {
  it("gets an answer at once, whatever the settings are", async () => {
    const { schedule, news } = setup();
    schedule.adopt(null);
    await pass(0);
    schedule.ask("check");
    expect(news()).toEqual(["check"]);
    await pass(100);
    schedule.ask("verify");
    await pass(1_000);
    expect(news()).toEqual(["check done", "verify", "verify done"]);
    // It counts for the settings too.
    schedule.adopt({ pause: 300, verify: "on_save" });
    schedule.wasSaved();
    await pass(5_000);
    expect(news()).toEqual([]);
  });

  it("comes before what is under way", async () => {
    const { schedule, time, news } = setup({ verify: "on_save" });
    schedule.wasSaved();
    await pass(500);
    expect(news()).toEqual(["check", "check done", "verify"]);
    schedule.ask("check");
    expect(news()).toEqual(["verify stopped", "check"]);
    // The proofs are still wanted.
    await pass(1_200);
    expect(news()).toEqual(["check done", "verify", "verify done"]);
    // Theirs ends as well when the text is another one.
    time.solve = 1_000;
    schedule.ask("verify");
    await pass(1_500);
    schedule.changed();
    expect(news()).toEqual(["verify", "verify stopped"]);
    schedule.close();
    await pass(5_000);
    expect(news()).toEqual([]);
  });
});
