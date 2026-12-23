import { spawnSync } from "node:child_process";
import { createHash } from "node:crypto";
import { copyFileSync, existsSync, lstatSync, mkdirSync, mkdtempSync, readFileSync, readdirSync, realpathSync, rmSync, writeFileSync } from "node:fs";
import { tmpdir } from "node:os";
import { dirname, join } from "node:path";
import { fileURLToPath } from "node:url";
import { afterAll, describe, expect, it } from "vitest";

const realScript = fileURLToPath(new URL("./build-release.ps1", import.meta.url));
const repoRoot = dirname(dirname(realScript));
const guides = ["PREVIEW.md", "PRIVACY.md", "COMPATIBILITY.md", "CHANGES.md"];
const targetTriple = "x86_64-pc-windows-msvc";
const fixtureRoots = [];
const processOptions = { encoding: "utf8", windowsHide: true, timeout: 15000 };
let shell = "pwsh.exe";
let unavailable = process.platform !== "win32" ? "Windows only" : "";
if (!unavailable) {
  const args = ["-NoProfile", "-NonInteractive", "-Command", "Get-ExecutionPolicy"];
  let probe = spawnSync(shell, args, processOptions);
  if (probe.error?.code === "ENOENT") {
    shell = "powershell.exe";
    probe = spawnSync(shell, args, processOptions);
  }
  if (probe.error) throw probe.error;
  if (probe.status !== 0) throw new Error(probe.stderr);
  if (["Restricted", "AllSigned"].includes(probe.stdout.trim())) unavailable = probe.stdout.trim();
}

const bootstrap = `
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
function global:git { throw 'The release script attempted to run Git' }
function global:npm {
    if ($args -contains 'tauri' -and $args -contains 'build' -and $args -contains '--no-bundle') {
        $index = [array]::IndexOf($args, '--target')
        if ($index -lt 0 -or $args[$index + 1] -ne '${targetTriple}') { throw 'Explicit Tauri target required' }
        Add-Content -LiteralPath $env:PF_RELEASE_STEPS -Value 'host'
        if ($env:PF_RELEASE_FAIL -eq 'host') { $global:LASTEXITCODE = 8; return }
        $release = Join-Path $env:CARGO_TARGET_DIR (Join-Path $args[$index + 1] 'release')
        New-Item -ItemType Directory -Path $release -Force | Out-Null
        [IO.File]::WriteAllText((Join-Path $release 'pinfeather.exe'), 'host fixture for explicit target')
    } elseif ($args -contains 'verify:release-assets') {
        $verify = (Get-Content -Raw -LiteralPath package.json | ConvertFrom-Json).scripts.'verify:release-assets'
        if ($verify -notlike '*--target ${targetTriple} *') { throw 'Explicit Cargo verification target required' }
        Add-Content -LiteralPath $env:PF_RELEASE_STEPS -Value 'verify'
        if ($env:PF_RELEASE_FAIL -eq 'verify') { $global:LASTEXITCODE = 9; return }
    } else {
        throw "Unexpected npm command: $args"
    }
    $global:LASTEXITCODE = 0
}
function global:cargo {
    $index = [array]::IndexOf($args, '--target')
    if ($args -notcontains 'build' -or $args -notcontains '--locked' -or $args -notcontains '--release' -or $index -lt 0 -or $args[$index+1] -ne '${targetTriple}') { throw 'Locked CLI build required' }
    if ($args -contains 'history_restore') {
        Add-Content -LiteralPath $env:PF_RELEASE_STEPS -Value 'restore'
        if ($env:PF_RELEASE_FAIL -eq 'restore') { $global:LASTEXITCODE = 13; return }
        $release = Join-Path $env:CARGO_TARGET_DIR (Join-Path $args[$index+1] 'release')
        [IO.File]::WriteAllText((Join-Path $release 'history_restore.exe'), 'restore fixture')
        $global:LASTEXITCODE = 0
        return
    }
    $expected = '-Ctarget-feature=+crt-static'
    if ($env:PF_RELEASE_ENCODED -eq 'yes') {
        if ($env:CARGO_ENCODED_RUSTFLAGS -cne ('-Cdebuginfo=0' + [char]31 + $expected)) { throw 'Encoded CRT setting missing' }
    } elseif ($env:RUSTFLAGS -cne ('-Cdebuginfo=0 ' + $expected)) { throw 'Static CLI runtime required' }
    Add-Content -LiteralPath $env:PF_RELEASE_STEPS -Value 'cli'
    if ($env:PF_RELEASE_FAIL -eq 'cli') { $global:LASTEXITCODE = 12; return }
    $release = Join-Path $env:CARGO_TARGET_DIR (Join-Path $args[$index+1] 'release')
    [IO.File]::WriteAllText((Join-Path $release 'pinfeather-cli.exe'), 'cli fixture')
    $global:LASTEXITCODE = 0
}
$env:RUSTFLAGS = '-Cdebuginfo=0'
$env:CARGO_ENCODED_RUSTFLAGS = if ($env:PF_RELEASE_ENCODED -eq 'yes') { '-Cdebuginfo=0' } else { $null }
$previousEncoded = $env:CARGO_ENCODED_RUSTFLAGS
try {
    if ($env:PF_RELEASE_PREVIEW -eq 'yes') { & $env:PF_RELEASE_SCRIPT -OutputDir $env:PF_RELEASE_OUTPUT -Preview }
    else { & $env:PF_RELEASE_SCRIPT -OutputDir $env:PF_RELEASE_OUTPUT }
} finally {
    if ($env:RUSTFLAGS -cne '-Cdebuginfo=0' -or $env:CARGO_ENCODED_RUSTFLAGS -cne $previousEncoded) { throw 'Leaked build flags' }
}
`;

function fixture({ preview = false, encoded = false, active = false, mismatch = false, failure = "", existing = false, occupied = false, stale = false } = {}) {
  const base = realpathSync(tmpdir());
  const root = mkdtempSync(join(base, "pinfeather-release-test-"));
  fixtureRoots.push({ root, base });
  const script = join(root, "tools", "build-release.ps1");
  const output = join(root, "Release Pair");
  const steps = join(root, "build-steps.log");
  mkdirSync(dirname(script), { recursive: true });
  copyFileSync(realScript, script);
  copyFileSync(join(repoRoot, "package.json"), join(root, "package.json"));
  if (preview) {
    for (const file of ["tools/Start-Preview.cmd", ...guides, "LICENSE"]) copyFileSync(join(repoRoot, file), join(root, file));
  }
  const rustPairing = "src-tauri/src/auto_paste/editor/pairing.rs";
  const cppPairing = "native-editor/EditorPairing.hpp";
  for (const path of [rustPairing, cppPairing]) {
    const target = join(root, path);
    mkdirSync(dirname(target), { recursive: true });
    copyFileSync(join(repoRoot, path), target);
  }
  if (mismatch) {
    const path = join(root, cppPairing);
    const cpp = readFileSync(path, "utf8").replace('L"pinfeather-editor.exe"', 'L"other-editor.exe"');
    writeFileSync(path, cpp);
  }
  writeFileSync(join(root, "src-tauri", "tauri.conf.json"), JSON.stringify({ bundle: { active } }));
  writeFileSync(join(root, "native-editor", "BUILD.cmd"), [
    "@echo off",
    '>> "%PF_RELEASE_STEPS%" echo editor',
    'if "%PF_RELEASE_FAIL%"=="editor" exit /b 10',
    'mkdir "%PINFEATHER_EDITOR_OUT%" || exit /b 11',
    '> "%PINFEATHER_EDITOR_OUT%\\pinfeather-editor.exe" echo editor fixture',
    '> "%PINFEATHER_EDITOR_OUT%\\Main.obj" echo build-only fixture',
    "exit /b 0",
    "",
  ].join("\r\n"));
  if (existing || occupied) {
    mkdirSync(output);
    if (occupied) writeFileSync(join(output, "keep.txt"), "preserved");
  }
  const staleExe = join(root, "target", "release", "pinfeather.exe");
  if (stale) {
    mkdirSync(dirname(staleExe), { recursive: true });
    writeFileSync(staleExe, "old default release executable");
  }
  const child = spawnSync(shell, ["-NoProfile", "-NonInteractive", "-Command", bootstrap], {
    ...processOptions,
    cwd: root,
    env: {
      ...process.env,
      TEMP: root, TMP: root, CARGO_TARGET_DIR: join(root, "target"),
      CARGO_BUILD_TARGET: "aarch64-pc-windows-msvc",
      PF_RELEASE_PREVIEW: preview ? "yes" : "no", PF_RELEASE_ENCODED: encoded ? "yes" : "no",
      PF_RELEASE_SCRIPT: script, PF_RELEASE_OUTPUT: output, PF_RELEASE_STEPS: steps, PF_RELEASE_FAIL: failure,
    },
  });
  expect(child.error).toBeUndefined();
  return { ...child, output, staleExe, steps: existsSync(steps) ? readFileSync(steps, "utf8").trim().split(/\r?\n/) : [] };
}

function verifyFixtureTree(path) {
  const info = lstatSync(path);
  if (info.isSymbolicLink() || realpathSync(path) !== path) throw new Error(`Fixture path redirects: ${path}`);
  if (info.isDirectory()) {
    for (const name of readdirSync(path)) verifyFixtureTree(join(path, name));
  }
}

afterAll(() => {
  for (const { root, base } of fixtureRoots) {
    if (dirname(root) !== base || realpathSync(base) !== base) throw new Error(`Fixture temp parent changed: ${root}`);
    verifyFixtureTree(root);
    rmSync(root, { recursive: true });
  }
});

describe.skipIf(Boolean(unavailable))(`Windows release pair builder (${unavailable || shell})`, () => {
  it.each([false, true])("builds and verifies before emitting a hashed pair (existing directory %s)", existing => {
    const build = fixture({ existing });
    expect(build.status, build.stdout + build.stderr).toBe(0);
    expect(build.steps).toEqual(["host", "verify", "editor"]);
    expect(readdirSync(build.output).sort()).toEqual(["pinfeather-editor.exe", "pinfeather.exe"]);
    for (const file of readdirSync(build.output)) {
      const destination = join(build.output, file);
      const hash = createHash("sha256").update(readFileSync(destination)).digest("hex").toUpperCase();
      expect(build.stdout).toContain(`${destination}  SHA-256 ${hash}`);
    }
  });

  it("launches a paused isolated profile even when the installation path contains !", () => {
    const lines = readFileSync(join(repoRoot, "tools/Start-Preview.cmd"), "utf8").trim().split(/\r?\n/);
    expect(lines).toContain("setlocal DisableDelayedExpansion");
    expect(lines).toContain("if not defined LOCALAPPDATA exit /b 2");
    expect(lines.at(-1)).toBe('start "" "%~dp0pinfeather.exe" --preview-data-dir "%LOCALAPPDATA%\\Pinfeather-Preview"');
  });

  it("only opens the restored preview after a successful restore", () => {
    const guide = readFileSync(join(repoRoot, "PREVIEW.md"), "utf8").replaceAll("\r\n", "\n");
    const blocks = Array.from(guide.matchAll(/```powershell\n([\s\S]*?)\n```/g), m => m[1]);
    const restore = blocks.find(block => block.includes("history_restore.exe"));
    expect(restore?.split("\n")).toEqual([
      expect.stringMatching(/^\$destination = '[^']+'$/),
      expect.stringMatching(/^\.\\history_restore\.exe '[^']+' \$destination && \.\\pinfeather\.exe --preview-data-dir \$destination$/),
    ]);
  });

  it("documents masked input and clears the temporary grant after any CLI result", () => {
    const guide = readFileSync(join(repoRoot, "PREVIEW.md"), "utf8");
    const section = guide.split("## 只读工具")[1]?.split("\n## ")[0];
    expect(section).toContain("PowerShell 7.1");
    expect(section).toMatch(/try \{\s*\$env:PINFEATHER_TOKEN = Read-Host [^\n]*-MaskInput/);
    expect(section).toMatch(/finally \{\s*Remove-Item -LiteralPath Env:PINFEATHER_TOKEN/);
  });

  it("packages the CLI, safe launcher and linked guides only in preview mode", () => {
    const build = fixture({ preview: true });
    expect(build.status, build.stderr).toBe(0);
    expect(build.steps).toEqual(["host", "verify", "editor", "restore", "cli"]);
    const members = ["LICENSE", ...guides, "Start-Preview.cmd", "history_restore.exe", "pinfeather-cli.exe", "pinfeather-editor.exe", "pinfeather.exe"];
    expect(readdirSync(build.output).sort()).toEqual([...members, "SHA256SUMS.txt"].sort());
    for (const file of guides) {
      const text = readFileSync(join(build.output, file), "utf8");
      expect(text).toEqual(readFileSync(join(repoRoot, file), "utf8"));
      for (const [, target, anchor] of text.matchAll(/\]\(([\w.-]*\.md)?(?:#([^)]+))?\)/g)) {
        expect(guides).toContain(target || file);
        if (anchor) {
          const linked = readFileSync(join(build.output, target || file), "utf8");
          const headings = linked.split(/\r?\n/).filter(line => /^#+ /.test(line));
          expect(headings.map(line => line.replace(/^#+ /, "").replaceAll("、", ""))).toContain(anchor);
        }
      }
    }
    const actual = readFileSync(join(build.output, "SHA256SUMS.txt"), "utf8").trim().split(/\r?\n/);
    const expected = members.map(name => createHash("sha256").update(readFileSync(join(build.output, name))).digest("hex") + "  " + name);
    expect(actual.sort()).toEqual(expected.sort());
  });
  it("preserves encoded Cargo flags and scopes static linking to the preview CLI", () => {
    const build = fixture({ preview: true, encoded: true });
    expect(build.status, build.stderr).toBe(0);
    expect(build.steps).toEqual(["host", "verify", "editor", "restore", "cli"]);
  });
  it("never delivers a partial preview on a failed restore build", () => {
    const build = fixture({ preview: true, failure: "restore" });
    expect(build.steps).toEqual(["host", "verify", "editor", "restore"]);
    expect(build.status).not.toBe(0);
    expect(existsSync(build.output)).toBe(false);
  });
  it("never delivers a partial preview on a failed CLI build", () => {
    const build = fixture({ preview: true, failure: "cli" });
    expect(build.steps).toEqual(["host", "verify", "editor", "restore", "cli"]);
    expect(build.status).not.toBe(0);
    expect(existsSync(build.output)).toBe(false);
  });

  it("takes the new explicit-target host when default release already holds a stale executable", () => {
    const build = fixture({ stale: true });
    expect(build.status, build.stdout + build.stderr).toBe(0);
    expect(readFileSync(join(build.output, "pinfeather.exe"), "utf8")).toBe("host fixture for explicit target");
    expect(readFileSync(build.staleExe, "utf8")).toBe("old default release executable");
  });

  it("rejects a nonempty directory before building and preserves its contents", () => {
    const build = fixture({ occupied: true });
    expect(build.status).not.toBe(0);
    expect(build.steps).toEqual([]);
    expect(readdirSync(build.output)).toEqual(["keep.txt"]);
    expect(readFileSync(join(build.output, "keep.txt"), "utf8")).toBe("preserved");
  });

  it.each([{ active: true }, { mismatch: true }])("rejects invalid bundle or pairing configuration %j", options => {
    const build = fixture(options);
    expect(build.status).not.toBe(0);
    expect(build.steps).toEqual([]);
    expect(existsSync(build.output)).toBe(false);
  });

  it.each([
    ["host", ["host"]],
    ["verify", ["host", "verify"]],
    ["editor", ["host", "verify", "editor"]],
  ])("does not publish after a %s failure", (failure, steps) => {
    const build = fixture({ failure });
    expect(build.status).not.toBe(0);
    expect(build.steps).toEqual(steps);
    expect(existsSync(build.output)).toBe(false);
  });
});

it.skipIf(process.platform !== "win32")("Windows PowerShell 5.1 parses the BOM script and preserves Chinese literals", () => {
  expect([...readFileSync(realScript).subarray(0, 3)]).toEqual([0xef, 0xbb, 0xbf]);
  const command = `
[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
if ($PSVersionTable.PSVersion.Major -ne 5 -or $PSVersionTable.PSVersion.Minor -ne 1) { exit 2 }
$tokens = $errors = $null
$null = [System.Management.Automation.Language.Parser]::ParseFile($env:PF_RELEASE_SCRIPT, [ref]$tokens, [ref]$errors)
if ($errors.Count) { $errors | ForEach-Object { [Console]::Error.WriteLine($_.Message) }; exit 3 }
($tokens | Where-Object Text -Like '*构建产物与配对文件名不符*').Text
`;
  const parsed = spawnSync("powershell.exe", ["-NoProfile", "-NonInteractive", "-Command", command], {
    ...processOptions, env: { ...process.env, PF_RELEASE_SCRIPT: realScript },
  });
  expect(parsed.error).toBeUndefined();
  expect(parsed.status, parsed.stderr).toBe(0);
  expect(parsed.stdout).toContain("构建产物与配对文件名不符，或文件为空。");
});
