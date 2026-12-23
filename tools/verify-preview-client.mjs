// Run only from the isolated Rust integration test. No real user profile or
// clipboard is required. Never put a grant on a process command line.
import { spawnSync } from "node:child_process";
import { strict as assert } from "node:assert";
import { join } from "node:path";
import { mkdtempSync } from "node:fs";
import { pathToFileURL } from "node:url";

const [mode, id] = process.argv.slice(2);
const { PINFEATHER_TEST_CLI: cli, PINFEATHER_TEST_INSPECTOR: inspector,
  PINFEATHER_TOKEN: token, PINFEATHER_TEST_DATA_ROOT: root } = process.env;
assert(cli && inspector && token && root && id);
const options = { encoding: "utf8", windowsHide: true, timeout: 20000, maxBuffer: 2 ** 20 };
function direct(...args) {
  const result = spawnSync(cli, args, options);
  assert(!result.error && !result.stderr.includes(token) && !result.stdout.includes(token));
  return result;
}
if (mode === "revoked") {
  const result = direct("read", id);
  assert(result.status !== 0 && !result.stdout);
  console.log("revoked: denied");
} else {
  assert.equal(mode, "active");
  const item = { id, name: "示例" };
  const text = "输入 {{主题}}";
  assert.deepEqual(JSON.parse(direct("list").stdout), [item]);
  assert.deepEqual(JSON.parse(direct("read", id).stdout), { ...item, text });
  assert.deepEqual(JSON.parse(direct("markdown", id).stdout), { ...item, markdown: text });
  const home = mkdtempSync(join(root, "inspector-"));
  // Forward the synthetic capability inside the launcher, never via OS argv.
  const launch = 'process.argv.splice(2,0,"--cli","-e","PINFEATHER_TOKEN="+process.env.PINFEATHER_TOKEN);import(process.env.INSPECTOR_URI)';
  function inspect(...args) {
    const result = spawnSync(process.execPath, ["-e", launch, "inspector", cli, "mcp", ...args], {
      ...options, cwd: home, env: { ...process.env, HOME: home, USERPROFILE: home,
        APPDATA: home, LOCALAPPDATA: home, MCP_CATALOG_PATH: join(home, "catalog.json"),
        INSPECTOR_URI: pathToFileURL(inspector).href }
    });
    assert(!result.error && !result.stderr.includes(token) && !result.stdout.includes(token));
    if (result.status !== 0) throw new Error("Inspector failed: " + result.stderr.slice(0, 400));
    return JSON.parse(result.stdout);
  }
  const tools = inspect("--method","tools/list").tools;
  assert.deepEqual(tools.map(t=>t.name).sort(), ["export_markdown", "list_collections", "read_collection"]);
  for (const [name, expected] of [["list_collections", [item]], ["read_collection",{...item,text}], ["export_markdown",{...item,markdown:text}]]) {
    const result = inspect("--method","tools/call","--tool-name",name,...(name==="list_collections"?[]:["--tool-arg","id="+id]));
    assert(!result.isError);
    assert.deepEqual(JSON.parse(result.content[0].text), expected);
    console.log(name + ": ok");
  }
}
