#!/usr/bin/env python3
"""Reproducible build helper for Pakpak on Windows MSVC.

Locates Visual Studio's MSVC toolset and Windows SDK without reg.exe (which may be
restricted in sandboxed environments), constructs a clean native environment (MSVC
link.exe first, avoiding Git's link.exe), normalizes PATH entries from MSYS/Git-Bash
format to Windows paths, and runs cargo / npm / tauri commands.

Usage:
  python scripts/build.py check
  python scripts/build.py test
  python scripts/build.py npm run build
  python scripts/build.py tauri build --bundles nsis
"""
import os
import re
import subprocess
import sys
from pathlib import Path

ROOT = Path(__file__).resolve().parent.parent


def normalize_win_path_entry(entry: str) -> str | None:
    entry = entry.strip().strip('"')
    if not entry:
        return None
    # Convert MSYS /x/... drive paths to X:\...
    m = re.match(r"^/([a-zA-Z])/(.*)$", entry)
    if m:
        entry = f"{m.group(1).upper()}:\\" + m.group(2).replace("/", "\\")
    else:
        entry = entry.replace("/", "\\")
    # Only keep entries that exist on Windows filesystem (drops /usr/bin aliases that don't map)
    if os.path.isdir(entry):
        return entry
    return None


def build_msvc_env() -> dict:
    env = os.environ.copy()
    raw_path = env.get("PATH", "")
    clean_entries: list[str] = []
    seen = set()
    for part in raw_path.split(os.pathsep):
        norm = normalize_win_path_entry(part)
        if norm and norm.lower() not in seen:
            seen.add(norm.lower())
            clean_entries.append(norm)

    cargo_bin = Path.home() / ".cargo" / "bin"
    system32 = Path(os.environ.get("SystemRoot", r"C:\Windows")) / "System32"

    # Locate Visual Studio via vswhere (no reg.exe)
    pf86 = os.environ.get("ProgramFiles(x86)", r"C:\Program Files (x86)")
    vswhere = Path(pf86) / "Microsoft Visual Studio" / "Installer" / "vswhere.exe"
    vs_root = None
    if vswhere.is_file():
        try:
            out = subprocess.run(
                [
                    str(vswhere),
                    "-latest",
                    "-products",
                    "*",
                    "-requires",
                    "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                    "-property",
                    "installationPath",
                ],
                capture_output=True,
                text=True,
                timeout=30,
            )
            cand = out.stdout.strip().splitlines()[0].strip() if out.stdout.strip() else ""
            if cand and os.path.isdir(cand):
                vs_root = Path(cand)
        except Exception:
            pass
    if vs_root is None:
        for fallback in [
            r"C:\Program Files\Microsoft Visual Studio\18\Enterprise",
            r"C:\Program Files\Microsoft Visual Studio\2022\Enterprise",
            r"C:\Program Files\Microsoft Visual Studio\2022\Community",
            r"C:\Program Files\Microsoft Visual Studio\2022\BuildTools",
        ]:
            if os.path.isdir(fallback):
                vs_root = Path(fallback)
                break
    if vs_root is None:
        raise RuntimeError("未找到安装 C++ 工具集的 Visual Studio")

    msvc_dir = vs_root / "VC" / "Tools" / "MSVC"
    msvc_versions = sorted(
        [p for p in msvc_dir.iterdir() if p.is_dir()],
        key=lambda p: tuple(int(x) if x.isdigit() else 0 for x in p.name.split(".")),
        reverse=True,
    )
    if not msvc_versions:
        raise RuntimeError(f"{msvc_dir} 下没有 MSVC 工具集")
    msvc_root = msvc_versions[0]

    sdk_root = Path(
        os.environ.get("WindowsSdkDir") or r"C:\Program Files (x86)\Windows Kits\10"
    )
    inc_root = sdk_root / "Include"
    sdk_vers = [
        p
        for p in inc_root.iterdir()
        if p.is_dir() and p.name[0].isdigit() and (p / "ucrt").is_dir()
    ]
    sdk_vers.sort(
        key=lambda p: tuple(int(x) for x in p.name.split(".") if x.isdigit()),
        reverse=True,
    )
    if not sdk_vers:
        raise RuntimeError(f"未找到 Windows SDK Include/ucrt 目录于 {inc_root}")
    sdk_ver = sdk_vers[0].name

    prepend = [
        str(msvc_root / "bin" / "Hostx64" / "x64"),
        str(sdk_root / "bin" / sdk_ver / "x64"),
        str(vs_root / "Common7" / "IDE"),
    ]
    if cargo_bin.is_dir():
        prepend.append(str(cargo_bin))

    # Also ensure real Node.js / npm dir present if WorkBuddy node dir was non-standard
    node_bin = Path(
        r"C:\Users\Administrator\.workbuddy\binaries\node\versions\22.23.4-6"
    )
    if node_bin.is_dir():
        prepend.append(str(node_bin))

    final_path = prepend + [str(system32), r"C:\Windows"] + clean_entries
    # Dedup preserve order
    seen2 = set()
    dedup_path = []
    for p in final_path:
        if p.lower() not in seen2 and os.path.isdir(p):
            seen2.add(p.lower())
            dedup_path.append(p)

    env["PATH"] = ";".join(dedup_path)
    env["INCLUDE"] = ";".join(
        [
            str(msvc_root / "include"),
            str(sdk_root / "Include" / sdk_ver / "ucrt"),
            str(sdk_root / "Include" / sdk_ver / "um"),
            str(sdk_root / "Include" / sdk_ver / "shared"),
            str(sdk_root / "Include" / sdk_ver / "winrt"),
            str(sdk_root / "Include" / sdk_ver / "cppwinrt"),
        ]
    )
    env["LIB"] = ";".join(
        [
            str(msvc_root / "lib" / "x64"),
            str(sdk_root / "Lib" / sdk_ver / "ucrt" / "x64"),
            str(sdk_root / "Lib" / sdk_ver / "um" / "x64"),
        ]
    )
    env["LIBPATH"] = str(msvc_root / "lib" / "x64")
    env["VCINSTALLDIR"] = str(vs_root / "VC") + "\\"
    env["VSINSTALLDIR"] = str(vs_root) + "\\"
    env["VCToolsInstallDir"] = str(msvc_root) + "\\"
    env["WindowsSdkDir"] = str(sdk_root) + "\\"
    env["UniversalCRTSdkDir"] = str(sdk_root) + "\\"
    env["UCRTVersion"] = sdk_ver
    env["WindowsSDKVersion"] = sdk_ver + "\\"
    env["DevEnvDir"] = str(vs_root / "Common7" / "IDE") + "\\"
    env.pop("PATHEXT", None) if False else None
    return env


def main() -> int:
    args = sys.argv[1:]
    if not args:
        print(__doc__)
        return 0
    env = build_msvc_env() if sys.platform == "win32" else os.environ.copy()

    sub = args[0]
    if sub == "check":
        cmd = ["cargo.exe", "check", "--manifest-path", str(ROOT / "src-tauri" / "Cargo.toml")] + args[1:]
        cwd = ROOT / "src-tauri"
    elif sub == "test":
        cmd = ["cargo.exe", "test", "--manifest-path", str(ROOT / "src-tauri" / "Cargo.toml")] + args[1:]
        cwd = ROOT / "src-tauri"
    elif sub == "cargo":
        cmd = ["cargo.exe"] + args[1:]
        cwd = ROOT / "src-tauri"
    elif sub == "npm":
        cmd = ["cmd.exe", "/d", "/s", "/c", "npm", *args[1:]]
        cwd = ROOT
    elif sub == "tauri":
        cmd = ["cmd.exe", "/d", "/s", "/c", "npm", "run", "tauri", "--", *args[1:]]
        cwd = ROOT
    else:
        cmd = args
        cwd = ROOT

    print("Running:", " ".join(cmd), flush=True)
    proc = subprocess.run(cmd, cwd=str(cwd), env=env)
    return proc.returncode


if __name__ == "__main__":
    sys.exit(main())
