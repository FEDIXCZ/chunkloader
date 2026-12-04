"""Exercise build orchestration with local command doubles, without building a server."""
import json
from pathlib import Path
import shutil
import subprocess
import tempfile
import unittest


def ps_string(value):
    return "'" + str(value).replace("'", "''") + "'"


class CompatibleBuildTests(unittest.TestCase):
    def run_build(self, skip_server):
        with tempfile.TemporaryDirectory(prefix="chunkloader-build-test-") as temporary:
            root = Path(temporary)
            (root / "scripts").mkdir()
            shutil.copy2(Path(__file__).resolve().parents[1] / "scripts/build-compatible.ps1", root / "scripts")
            (root / "server").mkdir()
            (root / "server/pumpkin-atomic-trim.patch").write_text("fixture patch\n")
            (root / "Pumpkin").mkdir()
            (root / "Cargo.lock").write_bytes(b"original lock\r\n")
            wrapper = root / "run.ps1"
            wrapper.write_text("""
$ErrorActionPreference = 'Stop'
function git {
    $global:LASTEXITCODE = 0
    if ($args -contains 'rev-parse') {
        if ($args -contains $global:testPumpkinSource) { '5bc73fbba8a9ea7784c0d9e5636308c1ec4a2b2b' }
        else { 'plugin-source-commit' }
    } elseif ($args -contains 'status') {
        if ([IO.File]::ReadAllText($global:testLock) -ne "original lock`r`n") { ' M Cargo.lock' }
    }
}
function cargo {
    $global:LASTEXITCODE = 0
    if ($args -contains '--config') {
        [IO.File]::WriteAllText($global:testLock, 'temporary SDK override')
        $wasm = Join-Path $env:CARGO_TARGET_DIR 'wasm32-wasip3/release'
        New-Item -ItemType Directory -Force (Join-Path $wasm 'examples') | Out-Null
        [IO.File]::WriteAllText((Join-Path $wasm 'chunkloader.wasm'), 'plugin fixture')
        [IO.File]::WriteAllText((Join-Path $wasm 'examples/trim_fixture.wasm'), 'test fixture')
    } elseif ($args -contains '--manifest-path') {
        $release = Join-Path $env:CARGO_TARGET_DIR 'release'
        New-Item -ItemType Directory -Force $release | Out-Null
        $name = if ($IsWindows -or $env:OS -eq 'Windows_NT') { 'pumpkin.exe' } else { 'pumpkin' }
        [IO.File]::WriteAllText((Join-Path $release $name), 'server fixture')
    }
}
function rustc { $global:LASTEXITCODE = 0; 'rustc fixture' }
""" +
                "$global:testPumpkinSource = " + ps_string(root / "Pumpkin") + "\n" +
                "$global:testLock = " + ps_string(root / "Cargo.lock") + "\n" +
                "& " + ps_string(root / "scripts/build-compatible.ps1") +
                " -PumpkinSource $global:testPumpkinSource -TargetDirectory " + ps_string(root / "target") +
                " -OutputDirectory " + ps_string(root / "dist") +
                (" -SkipServerBuild" if skip_server else "") + "\n", encoding="utf-8")
            shell = shutil.which("pwsh") or shutil.which("powershell")
            self.assertIsNotNone(shell, "PowerShell is required for build-compatible.ps1 tests")
            result = subprocess.run([shell, "-NoProfile", "-ExecutionPolicy", "Bypass", "-File", str(wrapper)], capture_output=True, text=True)
            self.assertEqual(result.returncode, 0, result.stdout + result.stderr)
            self.assertEqual((root / "Cargo.lock").read_bytes(), b"original lock\r\n")
            info = json.loads((root / "dist/build-info.json").read_text(encoding="utf-8-sig"))
            self.assertFalse(info["plugin_tracked_changes"], "temporary lock override must not dirty source provenance")
            self.assertEqual(info["server_built"], not skip_server)
            artifacts = info["artifacts_sha256"]
            self.assertEqual(len(artifacts), 2 if skip_server else 3)
            self.assertIn("chunkloader.wasm", artifacts)
            self.assertIn("trim_fixture.wasm", artifacts)
            for name, digest in artifacts.items():
                self.assertTrue((root / "dist" / name).is_file())
                self.assertEqual(len(digest), 64)

    def test_skip_server_emits_only_plugin_artifacts_and_restores_lock(self):
        self.run_build(True)

    def test_full_build_records_matching_server_artifact_and_restores_lock(self):
        self.run_build(False)


if __name__ == "__main__":
    unittest.main()
