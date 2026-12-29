import { expect, test } from "bun:test";
import { runInNewContext } from "node:vm";

test("reporters share ordering across reloads under frozen and reversing clocks", async () => {
  const script = await Bun.file(new URL("../templates/seq_units.txt", import.meta.url)).text();
  const load = runInNewContext(script + "\nreportCounter") as (
    realm: object,
    clock: () => number,
  ) => () => number;
  const realm = {};
  let now = 100;
  const clock = () => now;
  const first = load(realm, clock);
  expect(first()).toBe(100001);
  const restart = load(realm, clock);
  expect(restart()).toBe(100002);
  now = 90;
  expect(load(realm, clock)()).toBe(100003);
  expect(first()).toBe(100004);
  now = 100;
  expect(load({}, clock)()).toBe(100001);
});
