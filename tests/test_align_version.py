"""在临时工作区以另一版本解析完整依赖图，不修改发布输入，也不编译二进制。"""
import json
import os
from pathlib import Path
import shutil
import subprocess
import sys
import tempfile
import tomllib
import unittest


class ReleaseAlignment(unittest.TestCase):
    def test_desktop_and_tui_resolve_the_retagged_ipc(self):
        root = Path(__file__).resolve().parents[1]
        version = "9.8.7-rc.654"
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            shutil.copy2(root / "Cargo.lock", work)
            for manifest in [root / "Cargo.toml", *sorted(root.glob("aproxy-*/Cargo.toml"))]:
                directory = work / manifest.parent.relative_to(root)
                (directory / "src").mkdir(parents=True)
                shutil.copy2(manifest, directory)
                for target in ("lib.rs", "main.rs"):
                    if (manifest.parent / "src" / target).is_file():
                        (directory / "src" / target).touch()
            independent = {
                name: tomllib.loads((work / name / "Cargo.toml").read_text(encoding="utf-8"))["package"]["version"]
                for name in ("aproxy-tui", "aproxy-format")
            }
            env = {**os.environ, "GITHUB_EVENT_NAME": "workflow_dispatch", "DRY_RUN_VERSION": version}
            env.pop("GITHUB_ENV", None)
            subprocess.run([sys.executable, root / ".github/scripts/align-version.py"], cwd=work, env=env, check=True)
            host = next(line.split(": ")[1] for line in subprocess.check_output(["rustc", "-vV"], text=True).splitlines() if line.startswith("host:"))
            command = ["cargo", "metadata", "--locked", "--offline", "--format-version", "1", "--filter-platform", host]
            graph = json.loads(subprocess.check_output(command, cwd=work, env=env))
            packages = {p["name"]: p for p in graph["packages"] if p["id"] in graph["workspace_members"]}
            nodes = {n["id"]: n for n in graph["resolve"]["nodes"]}
            self.assertEqual(packages["aproxy-ipc"]["version"], version)
            for name in ("aproxy-desktop", "aproxy-tui"):
                self.assertIn(packages["aproxy-ipc"]["id"], nodes[packages[name]["id"]]["dependencies"])
                ipc = next(dep for dep in packages[name]["dependencies"] if dep["name"] == "aproxy-ipc")
                self.assertEqual(ipc["req"], f"={version}")
            for name, original in independent.items():
                self.assertEqual(packages[name]["version"], original)

    def test_tui_tag_changes_only_the_plugin(self):
        # 不复制主线的 manifest：独立发版不应读写它们，更不能用看板的 tag 改 IPC 依赖。
        root = Path(__file__).resolve().parents[1]
        with tempfile.TemporaryDirectory() as tmp:
            work = Path(tmp)
            (work / "aproxy-tui").mkdir()
            for path in ("Cargo.lock", "aproxy-tui/Cargo.toml"):
                shutil.copy2(root / path, work / path)
            env = {**os.environ, "GITHUB_EVENT_NAME": "push", "GITHUB_ENV": str(work / "env")}
            cmd = [sys.executable, root / ".github/scripts/align-version.py", "--tui"]
            for tag in ("v1.2.3", "format-v1.2.3", "tui-v", "tui-v1.2.3-rc.1t1", "tui-v01.2.3"):
                result = subprocess.run(cmd, cwd=work, env={**env, "GITHUB_REF_NAME": tag}, capture_output=True)
                self.assertNotEqual(result.returncode, 0, tag)
            self.assertFalse((work / "env").exists())
            for version in ("4.5.6-beta.7", "4.5.6"):
                subprocess.run(cmd, cwd=work, env={**env, "GITHUB_REF_NAME": f"tui-v{version}"}, check=True)
                for path in ("Cargo.lock", "aproxy-tui/Cargo.toml"):
                    original = tomllib.loads((root / path).read_text(encoding="utf-8"))
                    package = original["package"]
                    if path == "Cargo.lock":
                        package = next(p for p in package if p["name"] == "aproxy-tui")
                    package["version"] = version
                    self.assertEqual(tomllib.loads((work / path).read_text(encoding="utf-8")), original)
                self.assertEqual((work / "env").read_text().splitlines()[-1], f"RELEASE_VERSION={version}")


if __name__ == "__main__":
    unittest.main()
