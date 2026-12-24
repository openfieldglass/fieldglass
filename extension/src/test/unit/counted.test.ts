import * as assert from "assert";
import { counted } from "../../counted";

suite("counted", () => {
  test("is singular at one only", () => {
    assert.strictEqual(counted(0, "byte"), "0 bytes");
    assert.strictEqual(counted(1, "byte"), "1 byte");
    assert.strictEqual(counted(2, "color"), "2 colors");
    assert.strictEqual(counted(1, "entry", "entries"), "1 entry");
    assert.strictEqual(counted(2, "entry", "entries"), "2 entries");
  });
});
