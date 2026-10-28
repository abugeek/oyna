import test from "node:test";
import assert from "node:assert/strict";
import { parseCommandsFromSource } from "./check-ipc.mjs";

test("check-ipc scanner parses commands with intervening attributes, comments, and ignored non-commands", () => {
  const fixture = `
#[tauri::command]
pub fn plain_cmd(arg_one: String) -> String {
    arg_one
}

#[tauri::command]
#[expect(clippy::needless_pass_by_value)]
pub fn expect_cmd(arg_two: u32) {
}

#[tauri::command]
#[expect(
    clippy::too_many_arguments,
    reason = "IPC handler takes many params"
)]
#[allow(unused_variables)]
pub fn multi_line_cmd(foo_bar: bool) {
}

#[tauri::command]
/// This is a doc comment explaining the async command
#[expect(clippy::unused_async)]
pub async fn async_cmd(val: String) -> Result<(), ()> {
    Ok(())
}

pub fn ignored_non_command_fn(unused: i32) -> i32 {
    unused * 2
}
`;

  const commands = parseCommandsFromSource(fixture);

  // 1. Plain command
  assert.equal(commands.has("plain_cmd"), true, "plain_cmd should be recognized");
  assert.deepEqual(commands.get("plain_cmd"), ["argOne"]);

  // 2. Command with #[expect] between
  assert.equal(commands.has("expect_cmd"), true, "expect_cmd should be recognized");
  assert.deepEqual(commands.get("expect_cmd"), ["argTwo"]);

  // 3. Multi-line attribute
  assert.equal(
    commands.has("multi_line_cmd"),
    true,
    "multi_line_cmd with multi-line attribute should be recognized"
  );
  assert.deepEqual(commands.get("multi_line_cmd"), ["fooBar"]);

  // 4. pub async fn with intervening doc comment
  assert.equal(
    commands.has("async_cmd"),
    true,
    "async_cmd with doc comments and attributes should be recognized"
  );
  assert.deepEqual(commands.get("async_cmd"), ["val"]);

  // 5. Non-command function must be ignored
  assert.equal(
    commands.has("ignored_non_command_fn"),
    false,
    "ignored_non_command_fn must not be in commands map"
  );
  assert.equal(commands.size, 4, "Only the 4 tauri::command functions should be matched");
});
