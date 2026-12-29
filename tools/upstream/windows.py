"""Windows depot_tools bootstrap and local MSVC / SDK discovery."""

import json
import os
import re
import shutil
from contextlib import contextmanager
from pathlib import Path

from .depot import run


def junction(link, target):
    import _winapi

    if not link.exists():
        link.parent.mkdir(parents=True, exist_ok=True)
        _winapi.CreateJunction(str(target), str(link))
    if not link.samefile(target):
        raise ValueError(f"{link} already points to another workspace")
    return link


def configure(depot, env):
    import winreg

    env.setdefault("DEPOT_TOOLS_WIN_TOOLCHAIN", "0")
    # Git via Scoop may be a shim. depot_tools expects a Git\cmd directory.
    git = Path(run("git", "--exec-path", capture=True).strip()).resolve()
    home = next((p for p in git.parents if (p / "cmd/git.exe").is_file()), None)
    if home is None:
        raise ValueError("Git for Windows with cmd/git.exe is required")
    if home.name.lower() != "git" and not (depot / "git.bat").is_file():
        home = junction(depot.parent / "bootstrap-tools" / home.name / "Git", home)
    env["PATH"] = str(home / "cmd") + os.pathsep + env["PATH"]
    for marker, script in (
        ("python3_bin_reldir.txt", "bootstrap/win_tools.bat"),
        (".cipd_bin/vpython3.exe", "cipd_bin_setup.bat"),
    ):
        if not (depot / marker).is_file():
            run(os.environ["COMSPEC"], "/d", "/c", str(Path(script)), cwd=depot, env=env, retries=2)
    for key in ("INCLUDE", "LIB"):
        if any(not Path(p).exists() for p in env.get(key, "").split(";") if p):
            env.pop(key)
    if not env.get("WINDOWSSDKDIR"):
        with winreg.OpenKey(
            winreg.HKEY_LOCAL_MACHINE, r"SOFTWARE\Microsoft\Windows Kits\Installed Roots"
        ) as key:
            env["WINDOWSSDKDIR"] = winreg.QueryValueEx(key, "KitsRoot10")[0]

    if any(re.fullmatch(r"VS\d{4}_INSTALL", k.upper()) for k in env):
        return
    vswhere = (
        shutil.which("vswhere")
        or Path(env["PROGRAMFILES(X86)"]) / "Microsoft Visual Studio/Installer/vswhere.exe"
    )
    if Path(vswhere).is_file():
        installs = json.loads(
            run(
                vswhere,
                "-latest",
                "-products",
                "*",
                "-requires",
                "Microsoft.VisualStudio.Component.VC.Tools.x86.x64",
                "-format",
                "json",
                "-utf8",
                capture=True,
            ).lstrip("\ufeff")
        )
        if installs:
            major = installs[0]["installationVersion"].split(".")[0]
            year = {"17": "2022", "18": "2026"}.get(major)
            if year:
                env[f"vs{year}_install"] = installs[0]["installationPath"]
                env.setdefault("GYP_MSVS_OVERRIDE_PATH", installs[0]["installationPath"])


@contextmanager
def sdk_override(src, env, version):
    if not re.fullmatch(r"10\.0\.\d+\.\d+", version) or int(version.split(".")[2]) < 26100:
        raise ValueError(f"Expected a Windows SDK version >= 10.0.26100.0, got {version}")
    sdk = Path(env["WINDOWSSDKDIR"])
    for folder in (
        "Include/{}/um",
        "Include/{}/shared",
        "Include/{}/ucrt",
        "Lib/{}/um/x64",
        "Lib/{}/ucrt/x64",
    ):
        path = sdk / folder.format(version)
        if not path.is_dir():
            raise ValueError(f"Windows SDK is incomplete: {path}")
    setup = src / "build/toolchain/win/setup_toolchain.py"
    config = src / "build/config/win/BUILD.gn"
    updated, count = re.subn(
        rb"""(?m)^SDK_VERSION = ['"]10\.0\.\d+\.\d+['"]""",
        f"SDK_VERSION = '{version}'".encode(),
        setup.read_bytes(),
    )
    if count != 1:
        raise ValueError(f"Unknown SDK selection in {setup}")
    changes = {setup: updated}
    if int(version.split(".")[2]) < 28000:
        changes[config] = config.read_bytes().replace(
            b"NTDDI_VERSION=NTDDI_WIN11_BR", b"NTDDI_VERSION=NTDDI_WIN11_GE"
        )
    originals = {}
    try:
        for path, data in changes.items():
            original = path.read_bytes()
            if original != data:
                originals[path] = original
                path.write_bytes(data)
        yield
    finally:
        for path, data in originals.items():
            path.write_bytes(data)
